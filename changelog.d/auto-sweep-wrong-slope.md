Fixed:

- Display: in Auto sweep a noisy slow signal no longer shows a second, mirrored trace of the other slope through the
  trigger point at fast time bases (noise larger than the trigger hysteresis fired the trigger on the wrong slope;
  under an edge trigger with DC trigger coupling at the full sample rate, without hardware averaging, such a frame is
  now left out as in Normal, also at the fastest time bases and in High res) ([trigger](docs/protocols/trigger.md)).
