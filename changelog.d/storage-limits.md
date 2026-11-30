Fixed:

- Boot selection changes only its four bytes, and all raw writes check the card layout and byte limits.
  `card-install.py --arm` now selects OOS through those bytes instead of writing an ineffective `misc` command.
  One-shot disarm keeps a guarded shell fallback if the updater is missing or fails.
  One-shot disarm and data mounting wait up to ten seconds for their card node
  ([Updates](wiki/Updates-and-Going-Back.md)).
