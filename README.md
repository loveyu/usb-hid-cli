# usb-hid-cli

[简体中文](README.zh-CN.md)

A Rust command-line tool with local Token authorization to trigger hardware-emulated USB keyboard and mouse inputs via WCH **CH9329 / CH9329F** UART-to-HID devices (`WCH UART TO KB-MS_V2.0`, `1a86:e12a`).

## Features

- **Hardware-level HID emulation**: Sends framed UART commands (`0x57 0xAB` protocol mode) to CH9329 / CH9329F devices.
- **Token authorization**: Every command that interacts with the USB HID device requires a valid token (`--token` or `USB_HID_TOKEN`). Only SHA-256 digests are persisted in `config.toml` (`0600` permissions on Unix), compared in constant time.
- **Keyboard & Media control**: Single keys, key combinations (`ctrl+c`, `ctrl+shift+t`, `alt+f4`, `win+r`), US ASCII text typing, and consumer media keys (`volup`, `voldown`, `mute`, `playpause`, `next`, `prev`, `stop`).
- **Mouse control**: Relative movement (auto-chunked for large deltas), absolute positioning (`0..=4095` or pixel coordinates with `--width`/`--height`), left/right/middle/back/forward clicks, double click, hold/release (`down`/`up`), and scrolling.
- **Emergency release**: `release` command clears all pressed keyboard, media, and mouse states.

## Build

```bash
cargo build --release
```

Binary path: `target/release/usb-hid-cli`.

## Quick Start

1. Check available serial ports:

```bash
usb-hid-cli ports
```

2. Initialize configuration and generate the first authorization token (defaults to `~/.config/usb-hid-cli/config.toml`):

```bash
usb-hid-cli init --port /dev/ttyACM0 --baud 9600
```

Save the printed `uhid_...` token (it is only displayed once).

3. Export the token (or pass `--token <TOKEN>` per command) and verify hardware connectivity:

```bash
export USB_HID_TOKEN="uhid_..."
usb-hid-cli info
```

## Usage Examples

```bash
# Trigger key combinations & media keys
usb-hid-cli key enter
usb-hid-cli key ctrl+c
usb-hid-cli key ctrl+shift+t
usb-hid-cli key volup

# Type ASCII text (optionally press Enter at the end)
usb-hid-cli type "hello world" --enter

# Mouse relative movement & scrolling
usb-hid-cli mouse move 120 -40
usb-hid-cli mouse scroll -3

# Mouse absolute positioning (raw 0..=4095 or pixel coordinates)
usb-hid-cli mouse move-abs 2048 2048
usb-hid-cli mouse move-abs 960 540 --width 1920 --height 1080

# Mouse click / double-click / drag
usb-hid-cli mouse click left
usb-hid-cli mouse click left --double
usb-hid-cli mouse click right
usb-hid-cli mouse drag 200 0
# Or multi-step drag (pass --button during move to keep the button held)
usb-hid-cli mouse down left
usb-hid-cli mouse move 200 0 --button left
usb-hid-cli mouse up

# Release all keys and buttons
usb-hid-cli release
```

## Token Management

```bash
# Create an additional token
usb-hid-cli token create --name automation

# List registered tokens (shows SHA-256 prefix only)
usb-hid-cli token list

# Revoke a token by name
usb-hid-cli token revoke automation
```

## Linux Serial Permissions

On Linux, `/dev/ttyACM0` is typically owned by `root:dialout`. Either add your user to `dialout`:

```bash
sudo usermod -aG dialout "$USER"
```

Or add a udev rule for the WCH CH343 USB-to-Serial adapter (`1a86:55d3`), e.g. `/etc/udev/rules.d/99-wch-hid-serial.rules`:

```udev
SUBSYSTEM=="tty", ATTRS{idVendor}=="1a86", ATTRS{idProduct}=="55d3", MODE="0660", GROUP="plugdev"
```

Then reload udev rules (`sudo udevadm control --reload-rules && sudo udevadm trigger`).

## License

MIT
