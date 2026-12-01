Changed:

- Capable signed updates stage their candidate in the rollback slot, reducing the kexec payload; a staged handoff
  above 90 MiB is refused.
  Host-tested only; unit validation remains pending ([Updates](wiki/Updates-and-Going-Back.md)).

- Preflight applies the install payload ceiling, and status identifies candidates in the staging slot.
