# companion-rs

![A voice companion for Windows, shown in call mode with the chat behind it](docs/images/hero.png)

**A friend to talk to on your PC while you game, code or do anything else.** It's for people who find it easier to start things, and stick with them, when someone is around.

A small native Windows app in Rust. No Electron and no browser engine.

- 🎙️ **Just talk.** With Gemini Live it's a real voice call: it hears you, answers in about a second, and you can talk over it
- 🟣 **Call mode.** No text on screen, just a face that glows while it talks
- 💬 **It talks first sometimes**, like a friend in the room: a follow-up thought, a reaction when you open a game, a nudge to take a break
- 🖼️ **Make it yours.** Give it a name, a personality and a profile picture, which you can crop in the app
- 👀 **It can look at your screen**, only when you ask or turn sharing on
- 🧠 **It remembers you** between days, and goes over your chats now and then to remember more, in a plain text file you can edit
- 🎚️ **Tune its voice**: pick from 26 Gemini voices, and change the pitch and speed
- 🔁 **Built to stay on the line** when you go quiet, reconnecting by itself after a Wi-Fi drop or sleep, and following you to a new mic or headset
- 🇮🇱 **English and Hebrew**, with proper right-to-left text
- ⌨️ **Hotkeys that work inside games**: `Ctrl+Alt+Space` to talk or mute, `Ctrl+Alt+C` to show or hide

## Call mode

![Call mode while talking, hearing you, and muted](docs/images/states.png)

## Chat

Everything you both say is also written down, and you can type instead of talking.

| Gaming | Coding, in Hebrew and English |
|---|---|
| ![Chat about a game in the dark theme](docs/images/chat-dark.png) | ![Mixed Hebrew and English chat in the light theme](docs/images/chat-hebrew.png) |

*The chats are made up (`companion.exe --demo`).*

## Pick who you talk to

| | Gemini Live | Claude |
|---|---|---|
| Feels like | A live voice call | Push to talk, or typing |
| You need | A Gemini API key from [Google AI Studio](https://aistudio.google.com/apikey) (there's a free tier) | A Claude subscription, with [Claude Code](https://claude.com/claude-code) installed and signed in |
| Speech | Gemini hears and speaks directly | whisper.cpp and Piper, running on your PC |
| Hebrew voice | Yes | Understands Hebrew (NVIDIA GPU recommended); speaking it needs an Azure Speech key |
| Limits | Your Gemini API quota | Shared with your Claude Code usage |

A Gemini Pro subscription can't be used here, because Google doesn't offer that sign-in to other apps.

## Set up

**[⬇ Download the latest release](https://github.com/Daniel-Geron/companion-rs/releases/latest)**: one `companion.exe` for Windows 10 or 11 (64-bit), no installer. It isn't code-signed, so Windows SmartScreen may warn you the first time.

Then open it, go to **Settings → Who you're talking to**, and either:

- choose **Gemini Live** and paste your API key, or
- choose **Claude** and press **Set up voice**. This downloads the speech models once: about 240 MB, or 1.4 GB with Hebrew.

Wearing headphones? Leave that setting on, so you can interrupt it. On speakers, turn it off so it doesn't hear itself.

## Privacy

- Your chat, memory and settings stay in `%APPDATA%\companion-rs` on your PC. There's no server, account or telemetry of ours.
- What you say goes to the AI you picked. In Gemini mode the microphone streams to Google **the whole time you're connected and not muted**. In Claude mode, speech becomes text on your PC and only the text is sent.
- Screenshots are sent only when you ask it to look or turn on sharing.
- It's told the name of the app or window in front (not what's in it), unless you turn that off in Settings.
- To remember you better, it sends the recent chat to the AI now and then to update its memory list: to Gemini if you've added a Gemini key, otherwise to Claude.
- Google may use free-tier API content to improve its products. See the [Gemini API terms](https://ai.google.dev/gemini-api/terms).
- API keys are kept in Windows Credential Manager, or in a file encrypted for your Windows account if that isn't available.

It's an AI companion, not a therapist or a medical tool.

## For developers

You need [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

```powershell
git clone https://github.com/Daniel-Geron/companion-rs
cd companion-rs
.\build.ps1          # makes target\release\companion.exe
.\build.ps1 test
```

Built with a lot of help from Claude Code.

| Switch | What it does |
|---|---|
| `--demo` | Sample chat and canned replies in a separate data folder. No account needed |
| `--selftest "text"` | Sends one message through Claude Code and prints the reply |
| `--livetest "text"` | Sends one message to Gemini Live and saves the voice to a file |
| `--voicetest "text"` | Piper speaks it to a file and whisper writes it back |
| `--set-gemini-key` | Reads the key from stdin, so it never appears on a command line |
| `--devices` | Prints the default microphone and speakers |

`COMPANION_DATA=dir` uses another data folder. In demo mode, `COMPANION_DEMO_STATUS=speaking|listening|muted` and `COMPANION_DEMO_THEME=dark|light` set up screenshots.

## License

[MIT](LICENSE) for the code. The character picture in the screenshots isn't part of the app and isn't covered by that license.

Not affiliated with Google, Anthropic or Microsoft.
