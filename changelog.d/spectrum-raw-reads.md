Changed:

- The Spectrum view and the spectrum pane read every record raw and switch live compression off while they show, so
  the waveform rate can drop with them open. The Results pane keeps live compression and takes its lines from the raw
  records that come now and then. On deep records in Run the spectrum stays that of the last raw read in between.
