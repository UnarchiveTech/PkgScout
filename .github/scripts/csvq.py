"""Small CSV queries for the workflow summaries (real CSV parsing, not awk/grep).

  csvq.py count FILE COLUMN [STRIP]   rows per value of COLUMN (0-based), most first;
                                      STRIP cuts each value at its first ':'
  csvq.py rows FILE COLUMN VALUE      rows whose COLUMN equals VALUE, one per line
  csvq.py num FILE COLUMN VALUE       how many rows have COLUMN equal to VALUE
"""
import csv
import sys
from collections import Counter


def read(path):
    with open(path, newline="", encoding="utf-8") as handle:
        rows = list(csv.reader(handle))
    return rows[1:]


def cell(row, column):
    return row[column] if column < len(row) else ""


def main():
    command, path, column = sys.argv[1], sys.argv[2], int(sys.argv[3])
    rows = read(path)
    if command == "count":
        strip = len(sys.argv) > 4 and sys.argv[4] == "strip"
        values = [cell(row, column).split(":")[0] if strip else cell(row, column) for row in rows]
        for value, count in Counter(values).most_common(20):
            print(f"{count:7d} {value}")
    elif command == "rows":
        for row in rows:
            if cell(row, column) == sys.argv[4]:
                # a backtick run in the data must not close the markdown fence
                print(",".join(row).replace("`", "'")[:300])
    elif command == "num":
        print(sum(1 for row in rows if cell(row, column) == sys.argv[4]))


main()
