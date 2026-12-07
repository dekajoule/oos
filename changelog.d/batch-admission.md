Changed:

- With many triggers, a batch of records follows what the drawing workers can still take: a fresh batch shrinks
  while they are behind, and a batch is read only once a read-out buffer is free for it, instead of reading records
  that would be left out. Records the screen does not take in one step stay queued for the next instead of being
  dropped ([Features](wiki/Features.md)).
