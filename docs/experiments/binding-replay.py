"""Replay A -> B -> A observations in a disposable SQLite database. Never runs EDA."""

import re
import sqlite3
import sys
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory

PAIR = r'\("([a-f0-9]{64})", "([a-f0-9]{64})"\)'
TRACE = re.compile(rf"^parts=([02]) before={PAIR} changed={PAIR} restored={PAIR}$")


def replay(path, row):
    count, a, first, b, second, back, last = row
    assert (a, first) == (back, last) and a != b
    assert (first == second) == (count == "0")
    # Hold project, target and requested action constant. Epochs are simulated, not CLI data.
    state = "SELECT revision, projection, epoch FROM current"
    consume = """UPDATE current SET used=1 WHERE used=0
                 AND revision=? AND projection=? AND epoch=?"""
    with (
        closing(sqlite3.connect(path, isolation_level=None)) as reader,
        closing(sqlite3.connect(path, isolation_level=None)) as writer,
    ):
        assert writer.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
        writer.execute("CREATE TABLE current(revision, projection, epoch, used)")
        writer.execute("INSERT INTO current VALUES(?, ?, 1, 0)", (a, first))
        reader.execute("BEGIN")
        approved = reader.execute(state).fetchone()
        for revision, projection in [(b, second), (back, last)]:
            writer.execute(
                "UPDATE current SET revision=?, projection=?, epoch=epoch+1",
                (revision, projection),
            )
        fresh = writer.execute(state).fetchone()
        assert fresh[:2] == approved[:2] and fresh[2] != approved[2]
        assert reader.execute(state).fetchone() == approved
        try:
            reader.execute(consume, approved)
        except sqlite3.OperationalError as error:
            assert error.sqlite_errorcode == sqlite3.SQLITE_BUSY_SNAPSHOT
        else:
            raise AssertionError("stale transaction was upgraded")
        reader.rollback()
        assert reader.execute(consume, approved).rowcount == 0
        assert reader.execute(consume, fresh).rowcount == 1
        assert writer.execute(consume, fresh).rowcount == 0
    with closing(sqlite3.connect(path)) as reopened:
        assert reopened.execute(consume, fresh).rowcount == 0
    print(f"parts={count}: equal digests; stale, duplicate and reopened claims refused")


def main():
    if not __debug__:
        raise RuntimeError("run without -O: assertions are part of the experiment")
    lines = Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
    rows = [match.groups() for line in lines if (match := TRACE.fullmatch(line))]
    if [row[0] for row in rows] != ["0", "2"]:
        raise ValueError("expected one empty and one populated trace, in order")
    print("SQLite", sqlite3.sqlite_version)
    with TemporaryDirectory() as work:
        for row in rows:
            replay(Path(work) / f"{row[0]}.db", row)


if __name__ == "__main__":
    main()
