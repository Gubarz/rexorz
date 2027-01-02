# Rexorz

Rexorz is an independent desktop client for [Rex](https://www.superlogical.com/rex). Start a build in one terminal and use another while it runs. Your shells live on the Rex server, so you can close the desktop window and come back to the same work later.

![Rexorz showing a session sidebar, split terminals, and a floating terminal](assets/workspace.png)

## Get started

Choose a desktop build from [Releases](https://github.com/Gubarz/rexorz/releases). On Windows x86-64, extract the zip and open `rexorz.exe`. The Linux x86-64 build runs on Wayland and X11. The Mac bundle targets Apple Silicon on macOS 12 or later. For local sessions, install a Rex server on the same machine. [Installation guide](https://github.com/Gubarz/rexorz/wiki/Installation)

**Super+Shift+P** opens the command palette (Windows logo key on Windows, Command on Mac). Type `split` and choose **Split Pane Right** to put a second shell beside the first. [First-session walkthrough](https://github.com/Gubarz/rexorz/wiki)

Drag a pane header outside the window to open the running pane in its own tab and window. On Wayland, hold **Shift** before starting the drag if you have multiple Rexorz windows open. Press **Esc** to cancel.

To build from a Linux checkout, install Rust 1.96 or newer, Zig 0.17.x, and the desktop libraries listed in the installation guide, then run

```sh
make build
./target/release/rexorz
```
