#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Puts single mistakes into copies of kernel/, boots them, and sees whether a boot notices.

Runs on the host, as tools/boot.sh does: tests/kernel_mistakes.py [kvm|tcg] [which]
Which ones: a part of a name, or numbers as in 3,10-20.
tests/kernel_mistakes.py list: only looks whether each mistake still fits the code, and prints them.
BUILDS copies (2) are built at the same time, each with the limits of ./dev. One boot at a time. If
other things start virtual machines too, BOOT_LOCK can name a file that is locked during each boot.
A line of the result: number, file, mistake, then what noticed it first and how long after the start
of the kernel, everything that noticed it, and how far the boot came: to the end, or the last try
that it finished. Or "NOT NOTICED".
What can notice: a try that comes out differently from what is expected, by its name, a failed check
("panic"), the report of an exception that nobody expected ("exception"), the CPU starting again
("reset"), and the limit in time ("limit").
Mistakes that change nothing that could be seen have the reason with them.
Fails if another one is not noticed, or if one of these is.
"""
import collections
import concurrent.futures
import fcntl
import os
import queue
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

# For one boot, in seconds, the firmware included. Without a mistake it takes 13.
LIMIT = {"kvm": 30, "tcg": 60}

SWITCH, TASKS, CPU, EXCEPTIONS = "src/switch.rs", "src/tasks.rs", "src/cpu.rs", "src/exceptions.rs"
VECTORS, TIMER, SEGMENTS, LINK = "src/vectors.rs", "src/timer.rs", "src/segments.rs", "link.ld"
STEPS, MEMORY = "src/tries/steps.rs", "src/tries/memory.rs"

REGISTERS = "rax rcx rdx rbx rbp rsi rdi r8 r9 r10 r11 r12 r13 r14 r15".split()
PRESERVED = "rbx rbp r12 r13 r14 r15".split()


def in_frame(word, register):
    """The line of the macro that saves or loads all registers."""
    if (word, register) in (("push", "rax"), ("pop", "r15")):
        return f'"{word} {register}\n'
    if (word, register) == ("push", "r15"):
        return f'        {word} {register}"\n'
    return f"        {word} {register}\n"


# (file, name, text as it is, text with the mistake, ...). The text has to be there exactly once.
# More pairs of texts can follow. A last single text says why the mistake has no effect.
MISTAKES = [
    # The switch that is a call.
    *((SWITCH, f"switch: {r} not kept", f'"push {r}",', '"push rax",', f'"pop {r}",', '"pop rcx",')
      for r in PRESERVED),
    (SWITCH, "switch: r14 and r15 swapped",
     '"pop r15",\n        "pop r14",', '"pop r14",\n        "pop r15",'),
    (SWITCH, "first: stack not aligned",
     "let mut words = [0; PRESERVED + 2];", "let mut words = [0; PRESERVED + 1];",
     "(start as *mut [u64; PRESERVED + 2])", "(start as *mut [u64; PRESERVED + 1])"),

    # The interrupt that returns with another frame.
    *((SWITCH, f"other frame: {r} not kept",
       in_frame("push", r), in_frame("push", r).replace(r, "0"),
       in_frame("pop", r), in_frame("pop", r).replace(f"pop {r}", "lea rsp, [rsp + 8]"))
      for r in REGISTERS),
    (SWITCH, "other frame: r8 and r9 swapped", "pop r9\n        pop r8\n", "pop r8\n        pop r9\n"),
    (SWITCH, "other frame: no cld",
     '"cld",\n        "mov rdi, rsp",', '"mov rdi, rsp",'),
    (SWITCH, "first_frame: interrupts on from the start", "        1 << 1,\n", "        1 << 1 | 1 << 9,\n"),
    (SWITCH, "first_frame: stack not aligned",
     "let stack_pointer = stack.range().end - 8;", "let stack_pointer = stack.range().end - 16;"),

    # The interrupt that calls the switch.
    *((SWITCH, f"switch inside: {r} not kept",
       f'"push {r}",', '"push rbx",', f'"pop {r}",', '"lea rsp, [rsp + 8]",')
      for r in REGISTERS if r not in PRESERVED),
    (SWITCH, "switch inside: no cld",
     '"cld",\n        "lea rdi, [rsp + 9 * 8]",', '"lea rdi, [rsp + 9 * 8]",'),

    # Interrupts on and off.
    (CPU, "halt: sti and hlt apart", 'asm!("sti", "hlt", "cli"', 'asm!("sti", "nop", "hlt", "cli"'),
    (CPU, "halt: interrupts stay off", 'asm!("sti", "hlt", "cli"', 'asm!("hlt"'),
    (CPU, "halt: interrupts stay on afterwards", 'asm!("sti", "hlt", "cli"', 'asm!("sti", "hlt"'),
    (CPU, "InterruptsOff: on again also if they were off", "if self.were_on {", "if self.were_on || !self.were_on {"),
    (CPU, "InterruptsOff: never on again", "if self.were_on {", "if self.were_on && !self.were_on {"),
    (CPU, "InterruptsOff: does not turn them off",
     'unsafe { asm!("cli", options(nostack, preserves_flags)) };', ""),
    (CPU, "InterruptsOff: does not turn them off, and nobody checks",
     'unsafe { asm!("cli", options(nostack, preserves_flags)) };', "",
     '        assert!(!interrupts_are_on(), "shared data with interrupts on");\n', ""),
    (CPU, "InterruptsOff: looks after turning them off",
     "        let were_on = interrupts_are_on();\n", "",
     "        InterruptsOff { were_on }", "        let were_on = interrupts_are_on();\n        InterruptsOff { were_on }"),
    (TASKS, "new task: interrupts stay off", "    cpu::interrupts_on();\n", ""),
    (TASKS, "change: interrupts stay on",
     "Result<Option<usize>, Error>) {\n    let _off = InterruptsOff::new();\n", "Result<Option<usize>, Error>) {\n"),
    (TASKS, "change: interrupts on just before the switch",
     "`run`. Interrupts are off.\n", "`run`. Interrupts are off.\n    cpu::interrupts_on();\n"),
    (TASKS, "run: interrupts on between looking and halting",
     "            drop(now);\n            halt();\n",
     "            drop(now);\n            cpu::interrupts_on();\n            halt();\n"),
    (EXCEPTIONS, "gates: interrupts stay on in the handler", "0x8e << 40", "0x8f << 40"),

    # Stacks.
    (EXCEPTIONS, "handler of the timer on a stack of its own",
     "handler as usize as u64, 0);", "handler as usize as u64, u8::from(vector == 0x40));"),
    (EXCEPTIONS, "double fault on the stack that ran over", "        segments::DOUBLE_FAULT_STACK\n", "        0\n"),
    (SEGMENTS, "double fault: its stack not set",
     "    set_stack(DOUBLE_FAULT_STACK, Stack::DoubleFault.range().end);\n", ""),
    (LINK, "no gap below the stack of task 1, all others moved",
     ". += 16K; } :task_stack_0\n    . = ALIGN(4096) + 4096;", ". += 16K; } :task_stack_0\n    . = ALIGN(4096);"),
    (TASKS, "end: number free before the CPU has left the stack",
     "            now.ended = Some(from);\n", '            now.queue.stack_left(from).expect("ended");\n',
     "interrupts are off until the CPU is on another stack, and there is no second CPU that could start a task before"),
    (TASKS, "end: number never free", "            now.ended = Some(from);\n", "            let _ = from;\n"),
    (TASKS, "run: does not say that the stack was left",
     "        let mut now = NOW.borrow();\n        now.stack_was_left();\n        let end =",
     "        let mut now = NOW.borrow();\n        let end ="),

    # Vector registers.
    (VECTORS, "reset: control register of the vectors left out", "    words[3].store(CONTROL, Relaxed);\n", "    let _ = CONTROL;\n"),
    (VECTORS, "reset: control word of the x87 unit left out", "    words[0].store(CONTROL_X87, Relaxed);\n", "    let _ = CONTROL_X87;\n"),
    (VECTORS, "area not aligned", 'asm!("xsave64 [{}]"', 'asm!("xsave64 [{} + 8]"'),
    (VECTORS, "alignment of the area left out", "#[repr(align(64))]\n", ""),
    (VECTORS, "save: only 128 bits",
     'asm!("xsave64 [{}]", in(reg) &AREAS[owner], in("eax") PARTS', 'asm!("xsave64 [{}]", in(reg) &AREAS[owner], in("eax") 0b011'),
    (VECTORS, "load: only 128 bits",
     'asm!("xrstor64 [{}]", in(reg) &AREAS[owner], in("eax") PARTS', 'asm!("xrstor64 [{}]", in(reg) &AREAS[owner], in("eax") 0b011'),
    (VECTORS, "save_control: without that of the vectors", '"stmxcsr [{0} + 24]", ', ""),
    (VECTORS, "save_control: without that of the x87 unit", '"fnstcw [{0}]", ', ""),
    (VECTORS, "load_control: without that of the vectors", '"ldmxcsr [{0} + 24]", ', ""),
    (VECTORS, "load_control: without that of the x87 unit", '"fldcw [{0}]", ', ""),
    (TASKS, "vectors: not saved", "                vectors::save(from);\n", ""),
    (TASKS, "vectors: not loaded", "                vectors::load(to);\n", ""),
    (TASKS, "vectors: cut off, but only the control registers saved", "vectors::save(from)", "vectors::save_control(from)"),
    (TASKS, "vectors: area of a new task not reset", "    vectors::reset(task);\n", ""),

    # The timer and its controller.
    (TASKS, "tick: no end of interrupt", "    timer::end_of_interrupt();\n", ""),
    (TASKS, "tick: end of interrupt after the switch, switch inside",
     "    timer::end_of_interrupt();\n", "    if NOW.borrow().way == Way::CutOffOtherFrame {\n        timer::end_of_interrupt();\n    }\n",
     "        unsafe { switch::switch(save, load) };\n    }\n",
     "        unsafe { switch::switch(save, load) };\n    }\n    if NOW.borrow().way != Way::CutOffOtherFrame {\n        timer::end_of_interrupt();\n    }\n"),
    (TIMER, "set: one count too few", "scale(steps, timer, clock) + 1", "scale(steps, timer, clock)"),
    (TIMER, "set: twice as long", "scale(steps, timer, clock) + 1", "scale(2 * steps, timer, clock) + 1"),
    (TIMER, "start: controller not turned on", "SOFTWARE_ENABLE | SPURIOUS", "SPURIOUS"),
    (TIMER, "start: timer stays masked", "unsafe { write(TIMER_VECTOR, TIMER) };", "unsafe { write(TIMER_VECTOR, MASKED | TIMER) };"),
    (TIMER, "old controller not masked", "(0x21, 0xff), // masks\n        (0xa1, 0xff),", "(0x21, 0x00), // masks\n        (0xa1, 0x00),"),
    (TIMER, "old controller not touched", "        move_old_controller();\n", "",
     "the firmware has masked all its lines already"),

    # Whose turn it is, and what the timer is set to.
    (TASKS, "change: timer not set", "        now.set_timer();\n        if from == to {", "        if from == to {"),
    (TASKS, "tick: timer not set", "    now.set_timer();\n    if from == to {", "    if from == to {"),
    (TASKS, "tick: does not note that the timer has come", "    now.timer = None;\n", ""),
    (TASKS, "tick: does not look at the limit", "    if time >= now.limit {", "    if false && time >= now.limit {"),
    (TASKS, "tick: cuts off while switching is held back", "let only_marks = asks || HELD_BACK.load(Relaxed) != 0;", "let only_marks = asks;"),
    (TASKS, "tick: asked first, never cut off", "Way::AskedFirst => !MARK.load(Relaxed),", "Way::AskedFirst => true,"),
    (TASKS, "tick: asked first, cut off at once", "Way::AskedFirst => !MARK.load(Relaxed),", "Way::AskedFirst => false,"),
    (TASKS, "tick: mark stays after cutting off", "        MARK.store(false, Relaxed);\n        now.queue", "        now.queue"),
    (TASKS, "tick: after a mark only the limit counts", "time.saturating_add(now.turn).min(now.limit)", "now.limit"),
    (TASKS, "tick: not started again", "    if now.starts_again.contains(address) {", "    if false && now.starts_again.contains(address) {"),
    (TASKS, "tick: started again one instruction too late",
     "        *address = now.starts_again.start;", "        *address = now.starts_again.start + 7;"),
    (TASKS, "change: mark stays", "        MARK.store(false, Relaxed);\n        let time", "        let time"),
    (TASKS, "begin: mark stays", "    MARK.store(false, Relaxed);\n    HELD_BACK", "    HELD_BACK",
     "run starts with a call that takes the mark away. Only the measuring code looks at it without run"),
    (TASKS, "begin: count stays", "    HELD_BACK.store(0, Relaxed);\n", ""),
    (TASKS, "HeldBack: does not look when it ends",
     "        if HELD_BACK.load(Relaxed) == 0 {\n            look();\n        }\n", ""),
    (TASKS, "HeldBack: does not count", "HELD_BACK.store(HELD_BACK.load(Relaxed) + 1, Relaxed);", "HELD_BACK.store(HELD_BACK.load(Relaxed), Relaxed);",
     "        HELD_BACK.store(HELD_BACK.load(Relaxed) - 1, Relaxed);\n        if HELD_BACK", "        if HELD_BACK",
     "        HELD_BACK.store(HELD_BACK.load(Relaxed) - 1, Relaxed);\n        if mark", "        if mark"),
    (TASKS, "HeldBack: looks first", "        HELD_BACK.store(HELD_BACK.load(Relaxed) - 1, Relaxed);\n        if HELD_BACK.load(Relaxed) == 0 {",
     "        let mark = MARK.load(Relaxed);\n        compiler_fence(SeqCst);\n        HELD_BACK.store(HELD_BACK.load(Relaxed) - 1, Relaxed);\n        if mark && HELD_BACK.load(Relaxed) == 0 {"),

    # What the tries protect.
    (STEPS, "lock given back before the addition",
     "    Waiting::GivingUp.take();\n    add_one();\n    Waiting::GivingUp.give_back();\n",
     "    Waiting::GivingUp.take();\n    Waiting::GivingUp.give_back();\n    add_one();\n"),
    (MEMORY, "code to start again: ends before it writes",
     '        "mov [rip + {number}], rax",\n        ".global behind_add_one_again", "behind_add_one_again:",\n',
     '        ".global behind_add_one_again", "behind_add_one_again:",\n        "mov [rip + {number}], rax",\n'),
    (MEMORY, "code to start again: goes on behind the write",
     '"behind_add_one_again:",\n        "ret",', '"3:", "ret", "behind_add_one_again:",',
     '        ".global behind_add_one_again", ', '        ".global behind_add_one_again",\n        '),
]


# For the lock, in seconds.
WAITED = []


def parts(mistake):
    """File, name, pairs of texts, reason or None."""
    file, name, *texts = mistake
    reason = texts.pop() if len(texts) % 2 else None
    return file, name, list(zip(texts[::2], texts[1::2])), reason


def put_in(sources, mistake):
    """The text of the file with the mistake."""
    file, name, pairs, _ = parts(mistake)
    text = sources[file]
    for right, wrong in pairs:
        found = text.count(right)
        if found != 1:
            sys.exit(f"{file}: {name}: the text is there {found} times: {right!r}")
        text = text.replace(right, wrong)
    return text


def copy(source, folder):
    left_out = shutil.ignore_patterns(".git", ".omc", "build", "target", ".zig-cache", "zig-out")
    shutil.copytree(source, folder, ignore=left_out, symlinks=True)


def write(folder, sources):
    """All files, also the unchanged ones: the last mistake may have been in another one."""
    for file, text in sources.items():
        path = os.path.join(folder, "kernel", file)
        with open(path) as f:
            same = f.read() == text
        # What has not changed is not built again.
        if not same:
            with open(path, "w") as f:
                f.write(text)


def build(folder):
    """As tools/boot.sh does it, which then finds it done."""
    command = "cd kernel && cargo build --release --features '' --target-dir /work/build/target-kernel"
    done = subprocess.run([os.path.join(folder, "dev"), "sh", "-c", command],
                          stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if done.returncode != 0:
        raise RuntimeError("does not build: " + done.stderr[-1000:])


def follow(path, running):
    """The lines of a file that is being written, each with the time when it was there."""
    said = b""
    while True:
        ended = not running()
        try:
            with open(path, "rb") as f:
                f.seek(len(said))
                new = f.read()
        except FileNotFoundError:
            new = b""
        now = time.monotonic()
        lines = (said.rpartition(b"\n")[2] + new).split(b"\n")
        said += new
        for line in lines if ended else lines[:-1]:
            yield now, re.sub(r"\x1b\[[0-9;?=]*[A-Za-z]|\r", "", line.decode("ascii", "replace"))
        if ended:
            return
        time.sleep(0.02)


def boot(folder, accel):
    """What noticed something, each with the time since the start of the kernel, and how it ended."""
    log = os.path.join(folder, "build", "kernel.log")
    if os.path.exists(log):
        os.remove(log)
    lock = open(os.environ.get("BOOT_LOCK", os.devnull), "a")
    if "BOOT_LOCK" in os.environ:
        before = time.monotonic()
        fcntl.flock(lock, fcntl.LOCK_EX)
        WAITED.append(time.monotonic() - before)
    noticed, start, last, done = {}, None, None, "before the first try"
    environment = os.environ | {"BOOT_LIMIT": str(LIMIT[accel])}
    with lock, subprocess.Popen([os.path.join(folder, "tools", "boot.sh"), accel], env=environment,
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.PIPE, text=True) as run:
        for now, line in follow(log, lambda: run.poll() is None):
            if "KERNEL_START" in line:
                start = now
            if start is None:
                continue
            if line:
                last = now - start
            tried = re.match(r"TRY (\w+)(.*?) expected=(\w+) came_out=(\w+)", line)
            if tried:
                done = f"after {tried[1]}{tried[2]}"
            if tried and tried[3] != tried[4]:
                noticed.setdefault(tried[1], last)
            elif line.startswith("PANIC"):
                noticed.setdefault("panic", last)
            elif line == "EXCEPTION_EXPECTED false":
                noticed.setdefault("exception", last)
        said = run.stderr.read()
        total = time.monotonic() - start if start else 0
    if run.returncode == 0:
        return noticed, "to the end"
    status = re.search(r"QEMU ended with status (\d+)", said)
    if start is None or not status:
        raise RuntimeError("does not start: " + said[-1000:])
    if status[1] == "35":
        # It ended by itself: with the last try, or before that.
        return noticed, "to the end" if not {"panic", "exception"} & noticed.keys() else done
    kind = {"0": "reset", "124": "limit"}.get(status[1])
    if kind is None:
        raise RuntimeError(f"QEMU ended with status {status[1]}")
    noticed.setdefault(kind, last if kind == "reset" else total)
    return noticed, done


def fit(kernel):
    """The files that get mistakes. Ends the script if a mistake does not fit."""
    sources = {}
    for file in dict.fromkeys(m[0] for m in MISTAKES):
        with open(os.path.join(kernel, file)) as f:
            sources[file] = f.read()
    for mistake in MISTAKES:
        put_in(sources, mistake)
    return sources


def main():
    words = sys.argv[1:]
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    if words == ["list"]:
        fit(os.path.join(root, "kernel"))
        for number, (file, name, *_) in enumerate(MISTAKES, 1):
            print(f"{number:3} {file}: {name}")
        return
    accel = words.pop(0) if words and words[0] in LIMIT else "kvm"
    wanted = words[0] if words else ""
    if re.fullmatch(r"\d+(-\d+)?(,\d+(-\d+)?)*", wanted):
        ranges = [[int(n) for n in part.split("-")] for part in wanted.split(",")]
        chosen = [(n, m) for n, m in enumerate(MISTAKES, 1) if any(r[0] <= n <= r[-1] for r in ranges)]
    else:
        chosen = [(n, m) for n, m in enumerate(MISTAKES, 1) if wanted in m[0] + ": " + m[1]]
    if not chosen:
        sys.exit("no mistake with this number or text")
    # Otherwise the copies would stay.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("stopped"))
    began = time.monotonic()
    count, by_kind, alone = collections.Counter(), collections.Counter(), collections.Counter()
    os.makedirs(os.path.join(root, "build"), exist_ok=True)
    workers = int(os.environ.get("BUILDS", "2"))
    # The repository may change while this runs, so all copies are made from a first one.
    with (tempfile.TemporaryDirectory(prefix="kernel-mistakes-", dir=os.path.join(root, "build")) as below,
          concurrent.futures.ThreadPoolExecutor(workers) as pool):
        first = os.path.join(below, "first")
        copy(root, first)
        sources = fit(os.path.join(first, "kernel"))

        free = queue.SimpleQueue()
        for number in range(workers):
            folder = os.path.join(below, str(number))
            copy(first, folder)
            free.put(folder)
        one_boot = queue.SimpleQueue()
        one_boot.put(None)

        def run(changed):
            folder = free.get()
            try:
                write(folder, sources | changed)
                build(folder)
                turn = one_boot.get()
                try:
                    return boot(folder, accel)
                finally:
                    one_boot.put(turn)
            finally:
                free.put(folder)

        noticed, _ = run({})
        if noticed:
            sys.exit(f"without a mistake: {noticed}")

        results = {number: pool.submit(run, {m[0]: put_in(sources, m)}) for number, m in chosen}
        for number, mistake in chosen:
            file, name, _, reason = parts(mistake)
            try:
                noticed, end = results[number].result()
            except BaseException:
                # The boot that is on comes to its end, the others are left out.
                pool.shutdown(cancel_futures=True)
                raise
            if noticed:
                kind = min(noticed, key=noticed.get)
                says = f"{noticed[kind]:.1f} s {kind} | {', '.join(noticed)} | {end}"
                by_kind.update(noticed.keys())
                if len(noticed) == 1:
                    alone.update(noticed.keys())
            if reason:
                count["NOTICED ALTHOUGH WITHOUT EFFECT" if noticed else "without effect"] += 1
                says = f"NOTICED, but should be without effect: {says}" if noticed else "without effect: " + reason
            else:
                count["noticed" if noticed else "NOT NOTICED"] += 1
            print(f"{number:3} {file}: {name}: {says if noticed or reason else 'NOT NOTICED'}", flush=True)
    print(f"{len(chosen)} put in, {accel}, {(time.monotonic() - began) / 60:.0f} minutes, "
          f"{sum(WAITED) / 60:.0f} of them waiting for the lock: "
          + ", ".join(f"{n} {what}" for what, n in count.items()))
    print("noticed by: " + ", ".join(f"{kind} {n}" for kind, n in by_kind.most_common()))
    print("noticed by nothing else: " + (", ".join(f"{kind} {n}" for kind, n in alone.most_common()) or "none"))
    sys.exit(count["noticed"] + count["without effect"] != len(chosen))


if __name__ == "__main__":
    main()
