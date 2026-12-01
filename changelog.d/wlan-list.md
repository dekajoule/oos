Changed:

- The WLAN list shows the last results at once and follows a background scan while it is open; scans merge and list
  every network found, beyond the roughly 45 lines of a 4096-byte reply ([docs/wlan.md](docs/wlan.md)).
- While the WLAN picker is open, existing rows keep their positions and new names go at the end.
