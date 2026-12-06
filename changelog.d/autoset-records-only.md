Changed:

- Autoset always uses the recorded samples; the old optional levels route is ignored. A stored
  `autoset.levels = unit` in `/oos/system.conf` (or `OOS_AUTOSET_LEVELS=unit`) no longer changes Auto, and oos-ui notes
  it once in its log ([Features](wiki/Features.md)).
