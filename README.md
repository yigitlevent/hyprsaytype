# hyprsaytype

Speak, and it types into the window you're in. Dictation for [Hyprland](https://hypr.land),
in 89 languages and variants, on your own computer.

- **Private.** Your voice and your text never leave your computer.
- **Fast.** Each sentence is typed shortly after you pause, while you go on talking.
- **Small.** A language is a download of about 35 MB. No graphics card needed.
- **Careful.** It never presses Enter. If you move to another window it waits, and goes on when
  you're back.

## Install

You need Hyprland and PipeWire. On Arch, on a normal PC (x86-64):

```sh
sudo pacman -S --needed pipewire-audio wtype wl-clipboard libnotify
mkdir -p ~/.local/bin
curl -fL https://github.com/yigitlevent/hyprsaytype/releases/latest/download/hyprsaytype-x86_64 -o ~/.local/bin/hyprsaytype
chmod +x ~/.local/bin/hyprsaytype
```

Then add a key to `~/.config/hypr/hyprland.lua`:

```lua
hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("~/.local/bin/hyprsaytype toggle"))
```

or, with the older `hyprland.conf`:

```ini
bind = SUPER, SPACE, exec, ~/.local/bin/hyprsaytype toggle
```

Press it, talk, and press it again. The first time, it downloads English.

To update, run `hyprsaytype quit` and then the last two lines of the install again. To remove it,
run `hyprsaytype quit` and delete `~/.local/bin/hyprsaytype`, `~/.config/hyprsaytype` and
`~/.local/share/hyprsaytype`.

To build it yourself, with Rust 1.97 or newer:
`cargo install --locked --git https://github.com/yigitlevent/hyprsaytype`. That puts it in
`~/.cargo/bin` instead.

## Use

| Command | What it does |
| --- | --- |
| `hyprsaytype toggle` | Start, or stop. There's `start` and `stop` too |
| `hyprsaytype copy` | Copy the last text |
| `hyprsaytype language turkish` | Switch to a language, and download it if you don't have it |
| `hyprsaytype language auto` | Find out which of your languages you're speaking |
| `hyprsaytype languages` | All of them, with a `*` for the ones you have |
| `hyprsaytype remove turkish` | Take a language off your list |
| `hyprsaytype update` | Get newer versions of your languages |
| `hyprsaytype back turkish` | Return to the version before the update |
| `hyprsaytype status` | What it's doing, as JSON. `--follow` keeps going |

It uses your default microphone, and stops by itself after a minute without a word.

**Names it doesn't know** go in `~/.config/hyprsaytype/corrections.txt`, one per line:

```
Hyperland = Hyprland
```

## On your bar

`hyprsaytype status --follow` prints a line of JSON for every change: the state, the words so far,
how loud you are, your languages, downloads and updates. For Waybar, with `jq` installed:

```jsonc
"custom/dictation": {
    "exec": "~/.local/bin/hyprsaytype status --follow | jq --unbuffered -c '{text: (if .state == \"idle\" then \"mic\" else \"● mic\" end), class: .state, tooltip: (.partial + \" \" + .text | @html)}'",
    "return-type": "json",
    "on-click": "~/.local/bin/hyprsaytype toggle"
}
```

## Good to know

- One recording is in one language. To switch, stop and start again.
- Very short phrases are the hardest, above all for finding out the language.
- It goes online for two things: downloading the languages you choose, and asking GitHub once a day
  whether there are newer ones. `hyprsaytype updates off` ends the second. Nothing is updated until
  you say so.
- It's made for Hyprland and hasn't been tested on other desktops. KDE and GNOME don't allow this
  way of typing.

## Others like it

[hyprwhspr](https://github.com/goodroot/hyprwhspr) and [whisrs](https://github.com/y0sif/whisrs)
work on more desktops and with more speech models, online ones too.
[hyprsay](https://github.com/IlyasKhallouki/hyprsay) is for controlling Hyprland by voice, not for
typing.

## Development

```sh
cargo test --release                          # quick
cargo test --release -- --include-ignored     # the whole app too, downloads 70 MB
```

`catalog/update` makes the list of languages. `tests/voice` compares the speech recognition with
Whisper on your own voice.

## Credits

The speech recognition and its models are [tinyasr](https://github.com/dkaraush/tinyasr)
(Apache 2.0), included in `vendor/`, with [Silero VAD](https://github.com/snakers4/silero-vad) (MIT)
to find speech. hyprsaytype itself is under the [GPL 3.0](LICENSE).
