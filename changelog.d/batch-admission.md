Changed:

- With many triggers, a batch of records follows what the drawing workers can still take: its size shrinks while
  they are behind, and nothing is armed ahead or armed at all until a read-out buffer is free, instead of reading
  records that would be left out. Records the screen does not take in one step stay queued for the next instead of
  being dropped ([Features](wiki/Features.md)).
