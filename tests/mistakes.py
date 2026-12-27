#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Puts single mistakes into copies of src/ and sees whether the tests notice.

Runs in the container: DEV_CPUS=6 DEV_MEMORY=4g ./dev tests/mistakes.py [part of a name]
As many at the same time as the container has processors, each in a copy below build/.
A line of the result: number, file, mistake, then the groups of tests that noticed, with the number
of their tests that failed, or "NOT NOTICED".
Mistakes that change nothing a caller could see have the reason with them.
Fails if another one is not noticed, or if one of these is.
"""
import collections
import concurrent.futures
import json
import os
import queue
import re
import shutil
import signal
import subprocess
import sys
import tempfile

# In seconds of processor time, so it does not matter how much else is running. A group needs 10.
LIMIT = 60

# (file, name, text as it is, text with the mistake). The text has to be there exactly once.
# A fifth entry says why the change has no effect.
MISTAKES = [
    ("lib", "new: turn one too long", "turn,\n            turn_ends: 0,", "turn: turn + 1,\n            turn_ends: 0,"),
    ("lib", "new: turn one too short", "turn,\n            turn_ends: 0,", "turn: turn.saturating_sub(1),\n            turn_ends: 0,"),
    ("lib", "new: end of the turn starts as 1", "turn_ends: 0,", "turn_ends: 1,",
     "it is read only while a task runs, and set whenever one begins to run"),

    ("lib", "next_tick: the later of the two times", "chain(wakes).min()", "chain(wakes).max()"),
    ("lib", "next_tick: sleeping tasks ignored while one runs", "turn_ends.into_iter().chain(wakes).min()", "turn_ends.or(wakes)"),
    ("lib", "next_tick: end of the turn ignored while one sleeps", "turn_ends.into_iter().chain(wakes).min()", "wakes.or(turn_ends)"),
    ("lib", "next_tick: end of a turn although nobody runs", "self.running.map(|_| self.turn_ends)", "Some(self.turn_ends)"),
    ("lib", "next_tick: one too late", "self.running.map(|_| self.turn_ends)", "self.running.map(|_| self.turn_ends + 1)"),

    ("lib", "start: state not looked at", "self.expect(task, State::Free)?;", "self.state(task)?;"),
    ("lib", "start: wants a task that has ended", "self.expect(task, State::Free)?;", "self.expect(task, State::Ended)?;"),
    ("lib", "start: takes one that has ended too", "self.expect(task, State::Free)?;", "self.expect(task, State::Ended).or_else(|_| self.expect(task, State::Free))?;"),
    ("lib", "start: not made ready", "self.expect(task, State::Free)?;\n        self.make_ready(task);", "self.expect(task, State::Free)?;"),

    ("lib", "tick: wakes one at most", "while let Some(first) = self.asleep\n", "if let Some(first) = self.asleep\n"),
    ("lib", "tick: wakes one unit too early", "self.slots[first].wakes_by(now)", "self.slots[first].wakes_by(now + 1)"),
    ("lib", "tick: wakes one unit too late", "self.slots[first].wakes_by(now)", "self.slots[first].wakes_by(now.wrapping_sub(1))"),
    ("lib", "tick: wakes everybody", "self.slots[first].wakes_by(now)", "self.slots[first].wakes_by(u64::MAX)"),
    ("lib", "tick: the other sleeping tasks are lost", "self.asleep = self.slots[first].next;", "self.asleep = None;"),
    ("lib", "tick: link read after it has changed", "self.asleep = self.slots[first].next;\n            self.make_ready(first);", "self.make_ready(first);\n            self.asleep = self.slots[first].next;"),
    ("lib", "tick: woken, but not made ready", "            self.make_ready(first);\n", ""),
    ("lib", "tick: running one put at the back before the others wake", "        while let Some(first) = self.asleep\n",
     "        if let Some(running) = self.running && now >= self.turn_ends {\n            self.make_ready(running);\n            self.running = None;\n        }\n        while let Some(first) = self.asleep\n"),
    ("lib", "tick: turn not over at its end, only after it", "if now < self.turn_ends {", "if now <= self.turn_ends {"),
    ("lib", "tick: goes on only after the end of the turn", "if now < self.turn_ends {", "if now > self.turn_ends {"),
    ("lib", "tick: turn over one unit too early", "if now < self.turn_ends {", "if now + 1 < self.turn_ends {"),
    ("lib", "tick: never cuts off", "if now < self.turn_ends {", "if true {"),
    ("lib", "tick: always cuts off", "            if now < self.turn_ends {\n                return self.running;\n            }\n", ""),
    ("lib", "tick: before the end of the turn it says that nobody runs", "                return self.running;\n", "                return None;\n"),
    ("lib", "tick: running one not put at the back", "            self.make_ready(running);\n        }\n        self.running = self.ready.pop", "        }\n        self.running = self.ready.pop"),
    ("lib", "tick: next one taken only if nobody runs", "        self.running = self.ready.pop(&self.slots);\n", "        if self.running.is_none() {self.running = self.ready.pop(&self.slots);}\n"),
    ("lib", "tick: state of the next one stays ready", "            self.slots[next].state = State::Running;\n", ""),
    ("lib", "tick: no new turn", "            self.turn_ends = now.saturating_add(self.turn);\n", ""),
    ("lib", "tick: turn counted from the end of the last one", "now.saturating_add(self.turn)", "self.turn_ends.saturating_add(self.turn)"),
    ("lib", "tick: a turn without end overflows", "now.saturating_add(self.turn)", "now.wrapping_add(self.turn)"),
    ("lib", "tick: turn one unit too long", "now.saturating_add(self.turn)", "now.saturating_add(self.turn + 1)"),

    ("lib", "give_up: accepted while nobody runs", "        self.running.ok_or(Error::NobodyRunning)?;\n        self.turn_ends = now;", "        self.turn_ends = now;"),
    ("lib", "give_up: turn not ended", "        self.turn_ends = now;\n", ""),
    ("lib", "give_up: turn ends one unit later", "self.turn_ends = now;", "self.turn_ends = now + 1;"),

    ("lib", "sleep: always first in the list",
     "        while let Some(other) = *self.sleeper_after(before)\n            && self.slots[other].wakes_by(until)\n        {\n            before = Some(other);\n        }\n", ""),
    ("lib", "sleep: always last in the list", "self.slots[other].wakes_by(until)", "self.slots[other].wakes_by(u64::MAX)"),
    ("lib", "sleep: for equal times the later one first", "self.slots[other].wakes_by(until)", "self.slots[other].wakes_by(until.wrapping_sub(1))"),
    ("lib", "sleep: behind one that wakes a unit later", "self.slots[other].wakes_by(until)", "self.slots[other].wakes_by(until + 1)"),
    ("lib", "sleep: order turned round", "&& self.slots[other].wakes_by(until)", "&& !self.slots[other].wakes_by(until)"),
    ("lib", "sleep: search does not move on", "wakes_by(until)\n        {\n            before = Some(other);", "wakes_by(until)\n        {"),
    ("lib", "sleep: those behind it are lost", "self.slots[running].next = after;", "self.slots[running].next = None;"),
    ("lib", "sleep: old link kept", "        let after = self.sleeper_after(before).replace(running);\n        self.slots[running].next = after;\n", "        self.sleeper_after(before).replace(running);\n"),
    ("lib", "sleep: one unit too long", "State::Asleep(until);", "State::Asleep(until + 1);"),
    ("lib", "sleep: still the running one", "State::Asleep(until);\n        self.running = None;", "State::Asleep(until);"),
    ("lib", "sleep: nobody runs afterwards", "State::Asleep(until);\n        self.running = None;\n        Ok(self.tick(now))", "State::Asleep(until);\n        self.running = None;\n        Ok(None)"),
    ("lib", "sleep: time over already, ready before others that are due", "State::Asleep(until);\n        self.running = None;",
     "State::Asleep(until);\n        self.running = None;\n        if until <= now {\n            self.asleep = self.slots[running].next;\n            self.make_ready(running);\n        }"),

    ("lib", "wake: state not looked at", "        if !matches!(state, State::Asleep(_)) {\n            return Err(Error::WrongState(state));\n        }\n", ""),
    ("lib", "wake: one that waits for a lock", "!matches!(state, State::Asleep(_))", "!matches!(state, State::Asleep(_) | State::Waiting(_))"),
    ("lib", "wake: one that has ended", "!matches!(state, State::Asleep(_))", "!matches!(state, State::Asleep(_) | State::Ended)"),
    ("lib", "wake: one that is ready", "!matches!(state, State::Asleep(_))", "!matches!(state, State::Asleep(_) | State::Ready)"),
    ("lib", "wake: the running one", "!matches!(state, State::Asleep(_))", "!matches!(state, State::Asleep(_) | State::Running)"),
    ("lib", "wake: search stops at every other task", "&& other != task", "&& other == task"),
    ("lib", "wake: search does not move on", "&& other != task\n        {\n            before = Some(other);", "&& other != task\n        {"),
    ("lib", "wake: stays in the list", "        *self.sleeper_after(before) = self.slots[task].next;\n", ""),
    ("lib", "wake: those before it are lost", "*self.sleeper_after(before) = self.slots[task].next;", "self.asleep = self.slots[task].next;"),
    ("lib", "wake: those behind it are lost", "*self.sleeper_after(before) = self.slots[task].next;", "*self.sleeper_after(before) = None;"),
    ("lib", "wake: not made ready", "self.slots[task].next;\n        self.make_ready(task);", "self.slots[task].next;"),

    ("lib", "lock: holder not noted", "                wanted.holder = Some(running);\n", ""),
    ("lib", "lock: asking again not refused", "            Some(holder) if holder == running => Err(Error::AlreadyHolds),\n", ""),
    ("lib", "lock: refused if another one holds it", "if holder == running =>", "if holder != running =>"),
    ("lib", "lock: another one runs although it was free", "                Ok(self.running)\n", "                self.running = self.ready.pop(&self.slots).or(self.running);\n                Ok(self.running)\n"),
    ("lib", "lock: a tick although it was free", "                Ok(self.running)\n", "                Ok(self.tick(now))\n"),
    ("lib", "lock: not put in its queue", "                wanted.waiting.push(&mut self.slots, running);\n", ""),
    ("lib", "lock: waiting one is still the running one", "State::Waiting(lock);\n                self.running = None;", "State::Waiting(lock);"),
    ("lib", "lock: state names the first lock", "State::Waiting(lock);", "State::Waiting(0);"),
    ("lib", "lock: state stays running", "                self.slots[running].state = State::Waiting(lock);\n", ""),

    ("lib", "unlock: holder not looked at", "        if held.holder != Some(running) {\n            return Err(Error::NotHolder);\n        }\n", ""),
    ("lib", "unlock: one that another task holds", "if held.holder != Some(running) {", "if held.holder.is_none() {"),
    ("lib", "unlock: one that is free", "if held.holder != Some(running) {", "if held.holder.is_some_and(|holder| holder != running) {"),
    ("lib", "unlock: wrong reason", "return Err(Error::NotHolder);", "return Err(Error::AlreadyHolds);"),
    ("lib", "unlock: next one woken, but the lock is free", "held.holder = held.waiting.pop(&self.slots);\n        if let Some(next) = held.holder {", "held.holder = None;\n        if let Some(next) = held.waiting.pop(&self.slots) {"),
    ("lib", "unlock: handed over, but not made ready", "            self.make_ready(next);\n", "            let _ = next;\n"),
    ("lib", "unlock: all others woken", "        if let Some(next) = held.holder {\n            self.make_ready(next);\n        }\n",
     "        while let Some(next) = held.waiting.pop(&self.slots) {\n            self.slots[next].state = State::Ready;\n            self.ready.push(&mut self.slots, next);\n        }\n"),

    ("lib", "end: state not looked at", "self.expect(task, State::Running)?;", "self.state(task)?;"),
    ("lib", "end: control", "self.expect(task, State::Running)?;", "self.expect(task, State::Running)?;\n        let task = task.min(TASKS - 1);",
     "put in to see that a change alone is not taken for a mistake: the number is that small already"),
    ("lib", "end: with a lock", "        if let Some(lock) = self.locks.iter().position(|l| l.holder == Some(task)) {\n            return Err(Error::StillHolds(lock));\n        }\n", ""),
    ("lib", "end: only the first lock looked at", "self.locks.iter().position(", "self.locks.iter().take(1).position("),
    ("lib", "end: first lock not looked at", "self.locks.iter().position(", "self.locks.iter().skip(1).position("),
    ("lib", "end: refused if another one holds a lock", "position(|l| l.holder == Some(task))", "position(|l| l.holder != Some(task))"),
    ("lib", "end: reason names the first lock", "return Err(Error::StillHolds(lock));", "return Err(Error::StillHolds(0));"),
    ("lib", "end: number free before the stack was left", "self.slots[task].state = State::Ended;", "self.slots[task].state = State::Free;"),
    ("lib", "end: state stays running", "        self.slots[task].state = State::Ended;\n", ""),
    ("lib", "end: still the running one", "State::Ended;\n        self.running = None;", "State::Ended;"),
    ("lib", "end: next one gets the rest of the turn, nobody wakes", "State::Ended;\n        self.running = None;\n        Ok(self.tick(now))",
     "State::Ended;\n        let _ = now;\n        self.running = self.ready.pop(&self.slots);\n        if let Some(next) = self.running {\n            self.slots[next].state = State::Running;\n        }\n        Ok(self.running)"),

    ("lib", "stack_left: state not looked at", "self.expect(task, State::Ended)?;", "self.state(task)?;"),
    ("lib", "stack_left: number stays blocked", "        self.slots[task].state = State::Free;\n", ""),

    ("lib", "expect: turned round", "if state == expected {", "if state != expected {"),
    ("lib", "make_ready: state not set", "        self.slots[task].state = State::Ready;\n", ""),
    ("lib", "make_ready: not put in the queue", "        self.ready.push(&mut self.slots, task);\n", ""),
    ("lib", "sleeper_after: wrong start of the list", "None => &mut self.asleep,", "None => &mut self.running,"),

    ("queue", "wakes_by: not at the time itself", "until <= time", "until < time"),
    ("queue", "wakes_by: one unit too early", "until <= time", "until <= time + 1"),
    ("queue", "empty: last starts as 1", "last: 0,", "last: 1,",
     "it is read only when there is a first task, and set with every task put in"),
    ("queue", "push: old link kept", "        slots[task].next = None;\n", ""),
    ("queue", "push: not linked to the one before", "Some(_) => slots[self.last].next = Some(task),", "Some(_) => {}"),
    ("queue", "push: first one not put in", "None => self.first = Some(task),", "None => {}"),
    ("queue", "push: at the front", "Some(_) => slots[self.last].next = Some(task),", "Some(first) => {\n                slots[task].next = Some(first);\n                self.first = Some(task);\n                return;\n            }"),
    ("queue", "push: last not moved", "        self.last = task;\n", ""),
    ("queue", "pop: stays in the queue", "        self.first = slots[first].next;\n", ""),
    ("queue", "pop: the others are lost", "self.first = slots[first].next;", "self.first = None;"),
]


def workers():
    """As many as the container may use processors: its limit is a share of time, not a number of processors."""
    allowed = len(os.sched_getaffinity(0))
    with open("/sys/fs/cgroup/cpu.max") as f:
        quota, period = f.read().split()
    return allowed if quota == "max" else max(1, min(allowed, int(quota) // int(period)))


def copy(source, folder):
    for part in "src", "tests":
        shutil.copytree(os.path.join(source, part), os.path.join(folder, part))
    for part in "Cargo.toml", "Cargo.lock":
        shutil.copy(os.path.join(source, part), folder)


def build(folder, sources):
    """The program with the tests."""
    # All files, also the unchanged ones: the last mistake may have been in another one.
    for name, text in sources.items():
        with open(os.path.join(folder, "src", name + ".rs"), "w") as f:
            f.write(text)
    command = ["cargo", "test", "--no-run", "--test", "turns", "--message-format=json-render-diagnostics"]
    environment = os.environ | {"CARGO_TARGET_DIR": os.path.join(folder, "target")}
    done = subprocess.run(command, cwd=folder, env=environment, capture_output=True, text=True)
    if done.returncode != 0:
        raise RuntimeError("does not build: " + done.stderr[:1000])
    said = [json.loads(line) for line in done.stdout.splitlines()]
    return next(line["executable"] for line in said if line.get("executable"))


def test(folder, sources):
    """The groups of tests that failed, each with the number of failed tests or "never ends"."""
    program = build(folder, sources)
    listed = subprocess.run([program, "--list"], capture_output=True, text=True, check=True).stdout
    groups = dict.fromkeys(re.findall(r"^(\w+)::.*: test$", listed, re.M))
    limited = ["sh", "-c", f'ulimit -c 0; ulimit -St {LIMIT}; exec "$0" "$@"', program, "--test-threads=1"]
    runs = {group: subprocess.Popen(limited + [group + "::"], cwd=folder, text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT) for group in groups}
    failed = {}
    for group, run in runs.items():
        said = run.communicate()[0]
        names = re.findall(r"^    (\w+::\w+)$", said, re.M)
        if run.returncode == -signal.SIGXCPU:
            failed[group] = "never ends"
        elif run.returncode != 0 and names:
            failed[group] = str(len(set(names)))
        elif run.returncode != 0:
            raise RuntimeError(f"{group} stopped with {run.returncode}: {said[-1000:]}")
    return failed


def main():
    wanted = sys.argv[1] if len(sys.argv) > 1 else ""
    chosen = [(n, m) for n, m in enumerate(MISTAKES, 1) if wanted in m[0] + ": " + m[1]]
    if not chosen:
        sys.exit("no mistake with this text")
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    count = collections.Counter()
    by_group = collections.Counter()
    alone = collections.Counter()
    os.makedirs(os.path.join(root, "build"), exist_ok=True)
    # The repository may change while this runs, so all copies are made from a first one.
    with (tempfile.TemporaryDirectory(prefix="mistakes-", dir=os.path.join(root, "build")) as below,
          concurrent.futures.ThreadPoolExecutor(workers()) as pool):
        first = os.path.join(below, "first")
        os.mkdir(first)
        copy(root, first)
        sources = {}
        for name in "lib", "queue":
            with open(os.path.join(first, "src", name + ".rs")) as f:
                sources[name] = f.read()
        for number, (file, name, right, *_) in enumerate(MISTAKES, 1):
            found = sources[file].count(right)
            if found != 1:
                sys.exit(f"{number} {file}: {name}: the text is there {found} times")
        failed = test(first, sources)
        if failed:
            sys.exit(f"without a mistake: {failed}")

        free = queue.SimpleQueue()
        for number in range(workers()):
            folder = os.path.join(below, str(number))
            os.mkdir(folder)
            copy(first, folder)
            free.put(folder)

        def put_in(mistake):
            file, name, right, wrong, *_ = mistake
            folder = free.get()
            try:
                return test(folder, sources | {file: sources[file].replace(right, wrong)})
            except RuntimeError as error:
                raise RuntimeError(f"{file}: {name}: {error}") from None
            finally:
                free.put(folder)

        results = pool.map(put_in, [mistake for _, mistake in chosen])
        for (number, (file, name, _, _, *reason)), failed in zip(chosen, results):
            says = ", ".join(f"{group} {what}" for group, what in failed.items())
            by_group.update(failed.keys())
            if len(failed) == 1:
                alone.update(failed.keys())
            if reason:
                count["NOTICED ALTHOUGH WITHOUT EFFECT" if failed else "without effect"] += 1
                says = f"NOTICED by {says}, but should be " * bool(failed) + "without effect: " + reason[0]
            else:
                count["noticed" if failed else "NOT NOTICED"] += 1
            print(f"{number:3} {file}: {name}: {says or 'NOT NOTICED'}", flush=True)
    print(f"{len(chosen)} put in: " + ", ".join(f"{n} {what}" for what, n in count.items()))
    print("noticed by: " + ", ".join(f"{group} {n}" for group, n in by_group.items()))
    print("noticed by no other group: " + (", ".join(f"{group} {n}" for group, n in alone.items()) or "none"))
    sys.exit(count["noticed"] + count["without effect"] != len(chosen))


main()
