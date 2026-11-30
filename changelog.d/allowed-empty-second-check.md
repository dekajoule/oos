Changed:

- With an empty **Allowed**, oos-ui's own check also takes updates, MCP, SCPI, VXI-11 and HiSLIP from this network
  only, as the firewall does, so they stay closed to other addresses should the firewall fail to load. On a computer
  (`--serve`, no firewall) they now answer the computer itself and its LAN, no longer every address
  ([Remote Control](wiki/Remote-Control.md)).
