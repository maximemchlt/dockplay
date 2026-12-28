# DockPlay

A small capsule beside the [rustyfiles](https://github.com/gelenmedya/rustyfiles) Dock with what is playing: the cover, the title and the
artist, and previous, play / pause and next. It is an add-on: a program of its own that changes nothing in rustyfiles.

- It stands between the Dock's icons and its clock (above the clock when there is no room), and shows and hides with the Dock.
- It is there only while a program has a Windows media session (Spotify, a browser, the Media Player...).
- It follows the Dock's appearance, including HyperGlass and the shared taskbar background. The capsule fades into the shared background when the Dock merges.
- When the track changes, the cover crossfades, the title and artist slide into place, and the capsule adjusts its width smoothly. The play/pause icon animates when playback changes.
- Hover over the cover or text to open an animated preview with a larger cover, playback controls and a progress bar. Click the bar to seek when the player exposes seeking through Windows.
- Click the cover or text to open the source app. For browsers, DockPlay also selects the matching tab when its title identifies it uniquely.
- Right click, when several players are open: pick the one to follow, or leave it to Windows.
- Right click, Shown sources: untick the ones to leave out (a browser's videos, say). A new one is shown until you untick it. The list has the players that are open and, once you have changed it, the ones it had then. While only hidden ones are open the capsule hides; it is back as soon as a shown one opens.
- Right click: Start with Windows (off until you turn it on) and Quit. In English and French.
- It uses no network and needs no administrator rights.

**Limits.** The main monitor only, and a Dock at the bottom or the top of the screen. The Dock tells add-ons nothing about where it is, so
DockPlay finds its windows from outside. A later rustyfiles may need a later DockPlay. The preview shows playback times when the player reports a timeline.

**What it changes outside its folder.** Only the `DockPlay` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, when Start
with Windows is on, and `HKCU\Software\DockPlay` once you change the shown sources. `dockplay.exe --uninstall` ends the running copy and takes both
away.

## Building

Rust (stable) and the Visual Studio C++ Build Tools: `cargo test`, then `cargo build --release`.

Written with an AI coding tool. MIT licensed.
