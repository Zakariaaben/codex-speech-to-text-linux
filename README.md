# Codex Speech-to-Text for Linux

System-wide speech-to-text using the Codex/ChatGPT transcription API. Press a keyboard shortcut to start recording, press again to stop and transcribe to clipboard.

## Features

- **Toggle recording** with a single keyboard shortcut (default: `Alt+Shift+Q`)
- **Visual indicator**: 
  - Recording: pulsing red dot at bottom center of screen
  - Transcribing: three jumping red dots
- **Output modes**: clipboard, type directly, or both
- **Automatic auth**: Uses existing `~/.codex/auth.json` from Codex CLI/Desktop
- **Systemd integration**: Runs as a user service

## Requirements

- **ffmpeg** - for audio recording
- **PulseAudio** - audio backend (PipeWire with PulseAudio compatibility works too)
- **Python 3 + GTK 3** - for the visual indicator
- **Clipboard tool**: `wl-copy` (Wayland) or `xclip` (X11)
- **Codex authentication**: `~/.codex/auth.json` (from `codex login` or Codex Desktop)

## Installation

### Build from source

```bash
git clone https://github.com/zakaria/codex-speech-to-text-linux.git
cd codex-speech-to-text-linux
cargo build --release

# Install binary and indicator
mkdir -p ~/.local/bin
cp target/release/codex-speech-to-text ~/.local/bin/
cp recording-indicator.py ~/.local/bin/
```

### Install dependencies

**Debian/Ubuntu:**
```bash
sudo apt install ffmpeg pulseaudio-utils python3-gi wl-clipboard xclip libnotify-bin
```

**Arch:**
```bash
sudo pacman -S ffmpeg python-gobject wl-clipboard xclip libnotify
```

**Fedora:**
```bash
sudo dnf install ffmpeg python3-gobject wl-clipboard xclip libnotify
```

## Setup

### 1. Ensure you have Codex authentication

```bash
# If you have Codex CLI installed:
codex login

# Or if using Codex Desktop, auth.json is created automatically
```

### 2. Install systemd service

```bash
mkdir -p ~/.config/systemd/user
cp codex-speech-to-text.service ~/.config/systemd/user/

systemctl --user daemon-reload
systemctl --user enable --now codex-speech-to-text
```

### 3. Set up keyboard shortcut

**GNOME:**
```bash
# Settings > Keyboard > Shortcuts > Custom Shortcuts
# Command: /home/YOUR_USER/.local/bin/codex-speech-to-text toggle
# Shortcut: Alt+Shift+Q
```

**Cinnamon:**
```bash
dconf write /org/cinnamon/desktop/keybindings/custom-list "['custom0']"
dconf write /org/cinnamon/desktop/keybindings/custom-keybindings/custom0/name "'Codex Speech-to-Text'"
dconf write /org/cinnamon/desktop/keybindings/custom-keybindings/custom0/command "'/home/YOUR_USER/.local/bin/codex-speech-to-text toggle'"
dconf write /org/cinnamon/desktop/keybindings/custom-keybindings/custom0/binding "['<Alt><Shift>q']"
```

**KDE Plasma:**
```
System Settings > Shortcuts > Custom Shortcuts
Add new > Global Shortcut > Command/URL
```

**Hyprland:**
```conf
bind = ALT SHIFT, Q, exec, codex-speech-to-text toggle
```

**Sway/i3:**
```conf
bindsym Alt+Shift+q exec codex-speech-to-text toggle
```

## Usage

Press your configured shortcut (e.g., `Alt+Shift+Q`) to:
1. **Start recording** - A pulsing red dot appears at the bottom of the screen
2. **Stop and transcribe** - Press again; the indicator changes to jumping dots while transcribing
3. **Result** - Transcribed text is copied to your clipboard

### CLI Commands

```bash
# Toggle recording (for keyboard shortcuts)
codex-speech-to-text toggle

# Start/stop explicitly
codex-speech-to-text start
codex-speech-to-text stop

# Check status
codex-speech-to-text status

# Run daemon manually (usually handled by systemd)
codex-speech-to-text daemon

# Transcribe existing audio file
codex-speech-to-text transcribe --file recording.webm

# Check setup
codex-speech-to-text doctor

# Initialize config (optional - auto-uses ~/.codex/auth.json)
codex-speech-to-text init
```

## Configuration

Optional config file at `~/.config/codex-speech-to-text/config.json`:

```json
{
  "access_token": null,
  "account_id": null,
  "output_mode": "clipboard",
  "language": null,
  "audio_backend": "auto",
  "cleanup_enabled": true
}
```

| Option | Values | Description |
|--------|--------|-------------|
| `access_token` | string or null | Override token (default: use ~/.codex/auth.json) |
| `output_mode` | `clipboard`, `type`, `both` | Where to output transcription |
| `language` | `en`, `fr`, `es`, etc. | Language hint for transcription |
| `audio_backend` | `auto`, `pipewire`, `pulseaudio` | Audio recording backend |

## Troubleshooting

### Check setup
```bash
codex-speech-to-text doctor
```

### View daemon logs
```bash
journalctl --user -u codex-speech-to-text -f
```

### Restart daemon
```bash
systemctl --user restart codex-speech-to-text
```

### Test indicator manually
```bash
# Recording state
python3 ~/.local/bin/recording-indicator.py recording

# Transcribing state
python3 ~/.local/bin/recording-indicator.py transcribing
```

## License

MIT License
