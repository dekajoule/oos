Fixed:

- After a settings change, the hardware trigger status, the mask test and the zone test no longer act on a reading
  of a batch taken under the settings before: the trigger lamp shows the software status until a reading of the new
  settings comes (with `trig.hw_status = on`), a zone reading of the old settings is left out, and a mask failure
  counted under the old settings no longer stops the acquisition on Stop on fail. At fast time bases such a failure
  can still stop the acquisition one batch late (#974) ([trigger lock-in](docs/fork/trigger-lockin.md)).
