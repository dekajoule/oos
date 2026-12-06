Fixed:

- When the kexec start of an update fails, every step that puts the scope back (network links, routes, display,
  oos-ui, `/oos` writable, the update state) is tried even after one of them fails, and each failure is named in the
  update log and in the notice instead of being dropped ([trial start by kexec](docs/update.md#trial-start-by-kexec)).
