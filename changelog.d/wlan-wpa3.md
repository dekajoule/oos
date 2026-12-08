Added:

- WLAN joins WPA3-only (SAE) networks: the list marks them `WPA3`, a tap asks for the password, and the network joins
  with protected management frames and is saved like the others. Mixed WPA2/WPA3 networks join as before
  ([WLAN](docs/wlan.md)). Before going back to an older build, forget the WPA3-only network: older builds cannot read
  it and start WLAN with no saved networks ([Updates and going back](wiki/Updates-and-Going-Back.md)).
- WLAN: a password or network name with a `"` and a `#` after it is saved so that it reads back whole; before, the
  saved list could read back short or be refused at the next start.
