Fixed:

- SSH and the firewall follow the settings made on the screen when the data partition is missing (for example left
  unmounted after a failed check): the scripts of the image now read the settings kept in RAM then, as the screen
  does, so SSH no longer stays `off` with its switch on ([network](docs/network.md)). The update's
  `update.releases_only` is read from those settings too, and from `/oos/system.conf` whenever that file is there
  ([update](docs/update.md#release-statement)).
