# Simulation profile (soft proof)

To see how pages would look through an ICC profile, open **View → Simulation profile**:

- **No simulation profile** (the default) draws the pages as usual.
- **Simulate the output intent** uses the profile the document's output intent embeds.
- **Simulate an ICC profile…** uses a grey, RGB or CMYK `.icc` or `.icm` file (at most 32 MB).

The setting belongs to the open document and lasts until it is closed. It changes only what is
on screen (the page view, thumbnails and Organize): the file, exports, printing and print preview are unaffected.

Headless, `view_simulation_profile` takes `doc` and `profile` (`none`, `output-intent` or a file
path), and `page_render` then draws through the profile.

## Limits

The simulation takes the finished sRGB page into the profile and back (relative colorimetric,
with black point compensation), not each object. Colours are therefore already limited to sRGB
when the profile sees them, a CMYK page's own ink values are not kept, and paper white and black
ink are not simulated.
