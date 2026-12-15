# Known faults

- **Blue outlines at night (under investigation).** Bright blue edges can show around objects against the
  night sky or far shores. The cause is not known yet. If you see it, try `LARP_HEAP_DIRECT=0`, which turns
  off the direct write of per-frame graphics data, and report whether the outline goes away.
  The blue line along the edges of water (issue #6) is fixed in 1.1.1; tell us if night outlines remain.
- **Frame rate in the heaviest scenes.** Busy outdoor scenes still run at about 23 to 27 frames per second on
  an RX 7600 at a 720p render; the graphics card's own work is the limit there.
- **Short hitches** can still happen when new areas load, most of all while driving fast.
