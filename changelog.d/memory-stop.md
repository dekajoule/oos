Fixed:

- High process memory (RSS) stops acquisition and holds RUN while RSS rises; stable retained RSS permits RUN again.
  Stable retained records never cause an exit. Continued growth above the hard limit for five seconds causes a
  clean restart, with acquisition stopped until RUN or Single ([process memory containment](docs/memory.md)).
