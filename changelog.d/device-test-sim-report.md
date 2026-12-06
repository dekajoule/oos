Fixed:

- Each `device-test.py --sim` run gets its own report directory and its own simulator ports by default, so runs at
  the same time no longer test one simulator or overwrite each other's results ([Host tools](tools/README.md)).
