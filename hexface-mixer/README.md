# hexface-mixer

The speaker in the panel shows and changes the volume of the sound output. Click it to open the
mixer, which has one column for the output, one for each program that plays sound and one for the
system sounds. It works with PipeWire and PulseAudio, on X11 and Wayland.

## Use it

| Action | Result |
| --- | --- |
| Turn the wheel over the speaker | Change the output's volume by 5 percent |
| Middle-click the speaker | Mute the output, or turn it on again |
| Click the speaker | Open or close the mixer |
| Drag a slider | Change that volume |
| Turn the wheel over a slider | Change that volume by 5 percent |
| Click the icon of a column | Mute it, or turn it on again |
| Click **Device**, with several outputs | Choose the output. Programs that play sound move to it |
| Press Escape or click elsewhere | Close the mixer |

Programs appear when they begin to play and leave when they stop. Streams of one program share a
column. New panels have the speaker behind the clock, beside the bell. Panels from older versions
get both once. Remove it or add it again as **Sound Mixer** in Panel Items.

## Source

| File | Content |
| --- | --- |
| `mod.rs` | The panel button |
| `popup.rs` | The window with the columns |
| `strip.rs` | One column |
| `client.rs` | The connection, on a thread of its own |
| `server.rs` | The replies of the sound server and the columns that follow from them |
| `text.rs` | The words in English and Portuguese |
