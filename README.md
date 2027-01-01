# Kuppo Notch

A Mac-style notch for Windows, with a glass bar to match. The notch sits at the top of your screen, shows the time and what's playing, and opens when you click it. Kuppo lives in it. One small native app, written in Rust, and open source.

![Kuppo in the notch: he looks around, is happy about a message, sways to music and worries about a low battery](docs/kuppo.gif)

![The open notch: home, GitHub, Claude limits and screen time, with example data](docs/widgets.png)

![The bottom bar with its Start menu and quick settings open, with example apps](docs/bar.jpg)

![Alt+Tab with a picture of every window, with example windows](docs/switch.jpg)

![A file on its way to Kuppo, and Kuppo singing along with a made-up line](docs/shelf-and-lyrics.png)

![Kuppo's hats, AI agents, lyrics and the shelf, with example data](docs/together.png)

## What it does

- **Kuppo** hangs from the edge of your screen. He watches the pointer, sways to your music, cheers for new messages, worries about empty batteries and naps when you're away. Click him and he hops. He types along when you type, and earns hats as you listen to music, finish to-dos and save clips.
- **Shelf:** drag files, links or text onto the notch and Kuppo holds them. Drag them out again wherever you need them. Your files stay where they are.
- **AI agents in one place:** see which Claude Code, Codex and Cursor chats are working, need you or are done.
- **Lyrics that move with the song**, with Kuppo singing along. Off until you turn them on. Without them, the closed notch shows the song's name.
- **Updates in one click.** Kuppo tells you when there is a new version.
- **Now playing:** title, artist, cover, progress, and previous / play / next. Works with any app that shows up in Windows' own media controls, such as Spotify or YouTube in a browser.
- **Color that follows the cover** of the current song.
- **Mouse, headset and laptop battery** at a glance, found automatically, with a warning when one runs low. When your headset connects, the notch shows it with its battery.
- **On the screen you want:** the main one, another one, or all of them.
- **Clock and date.**
- **One-minute clips:** saves the last minute of your main screen, even if you weren't "recording".
- **Cut and share:** a new clip shows up in the notch. Pull the two ends to the good part, then copy it or drag it straight into a chat. **Fit Discord** makes it small enough for a free account. The original stays as it is.
- **Microphone and camera light:** a small dot when an app uses your microphone (orange) or camera (green), and which one. `Ctrl+Alt+M` mutes every microphone at once.
- **Widgets:** timers, to-dos, calendar, app search, AI limits, GitHub and more, in small tabs. Switch off the ones you don't want.
- **A new bottom bar, if you want it:** floating glass pills in place of the Windows taskbar, with its own Start menu.
- **New messages** slide into the notch with the sender and the text. Click one to open its app. During fullscreen games they wait until you're done.
- **Answer right there.** When Claude Code asks something, or Claude Code or Codex wants to run a command, it appears in the notch with its buttons. Buttons in other apps' notifications can show up too, where the app allows it.
- **Alt+Tab with live pictures** of your windows, if you want it.
- **Search from anywhere:** `Alt+Space` finds your apps, files and folders, does sums and units, and searches the web. It also knows your browser's bookmarks and your clipboard list.
- **Commands in the search:** type `timer 10`, `todo buy milk`, `note`, `focus`, `mute discord`, `mute mic`, `clip it`, `copy text`, `colour` or `lock`. A `?` lists them all.
- **Copy text from the screen:** press `Ctrl+Alt+T` and mark a picture, a video or anything else you can't select. The text in it is copied. Mark a QR code and you get what it says, with a button if it's a link.
- **Clipboard list:** what you copied lately, one click away. It's off until you turn it on.
- **Sound mixer:** a volume slider and mute button for each app, so you can turn the game down and keep your friends loud.
- **Out of the way in games:** in fullscreen games the notch shrinks to a small clock, or hides if you turn on **Notch and bar > Hide in fullscreen games**. Clips keep working either way.
- **A card for your games:** hold the mouse wheel for half a second and a card opens over the game, with your music, the volume of the game and of Discord, a mute button and **Save clip**. No Alt+Tab needed.
- **Out of the way in browsers:** it tucks itself away over your tabs, whichever browser you use.

## Download

1. Get `Notch.exe` from the [latest release](https://github.com/jughead-z/kuppo-notch/releases/latest).
2. Put it in a folder where it can stay, and open it. There is nothing to install.
3. In the setup window, tick what you want, then pick your microphone and headset. Say "notch clip it" to check that it hears you.
4. Right-click the notch and pick **Start with Windows** if you want it every day.

The file isn't signed, so Windows may say "Windows protected your PC". If you trust it, choose **More info**, then **Run anyway**. You can also build it yourself, as described below.

To remove it, first turn off **Answer Claude Code here** and **Answer Codex here** if you use them, and disconnect any services you connected (the **X** on their page), which also removes their keys. Then untick **Start with Windows**, choose **Quit Notch**, and delete the file and the folder `%APPDATA%\Notch`. Your settings are in the registry, under `HKEY_CURRENT_USER\Software\Notch`; delete that key too if you don't want to keep them. Clips you saved stay where they are.

## Using it

| Do this | To |
|---|---|
| Click the notch, or `Ctrl+Alt+N` | open or close it. With **Notch and bar > Open when I point at it**, resting the pointer on it is enough |
| `Ctrl+Alt+C` | save the last minute as a clip |
| `Ctrl+Alt+M` | mute or unmute every microphone |
| `Ctrl+Alt+T` | copy text or a QR code from the screen. `Esc` cancels |
| `Ctrl+Alt+X` | open the clipboard list, once it is turned on |
| Hold the mouse wheel for half a second, in a fullscreen game | open the game card, or close it. To use a side button or a key such as `F9` instead, pick **Notch and bar > Choose its button**; one press is then enough |
| The same keys with `Shift` | do the same, when another program already uses the ones above. The right-click menu shows which keys work |
| `Alt+Space` | search your PC. Type, pick with the arrows, and press `Enter` to open or `Ctrl+Enter` to see where a file is. If another app already has these keys, it is `Ctrl+Alt+Space`; the right-click menu shows which |
| Say **"notch clip it"** | save a clip, hands-free (at most once a minute). Say it on its own, not in the middle of a sentence |
| Point at a message | keep it on screen (otherwise it goes after 4 seconds); click the **X** to put it away |
| Click a button in a message | answer it. If you do nothing, you can still answer in the app itself |
| Click **Copy 482913** in a message | copy the code to sign in with. It stays out of clipboard lists, Windows' own included |
| Click **Join** in a message or reminder | open the video meeting (Google Meet, Zoom, Teams, Webex, Whereby or Jitsi) |
| Look at the notch during a download | see how much has arrived. When it's done, open the file or see where it is |
| `Alt+Tab` | switch windows, once **Notch and bar > New Alt+Tab** is on (it comes with the new bar). Use the arrows or the mouse to pick, `Esc` to leave |
| Drag something onto the notch | give it to Kuppo |
| Open the notch and drag from **Day > Shelf** | take it out again; a click opens it |
| Click Kuppo in the open notch, while nothing plays | choose what he wears |
| Right-click the notch, then **Notch and bar > Show the notch on** | choose its screen, or every screen. It opens on the one where you click it, and `Ctrl+Alt+N` opens it where the pointer is |
| Right-click the notch | settings, clips folder, start with Windows, quit |

Messages come from Windows' own notifications. Notch shows them and forgets them: nothing is saved or sent. The list behind the clock is Windows' own list, so what you clear there is gone from Windows too. A small sound plays with each one. While Notch runs, Windows' own notifications stay quiet: no pop-up and no sound, through Windows' Focus assist, which goes back to how you had it when Notch closes. Alarms still ring, and everything is still in Windows' own list. Turn any of this off, or hide what messages say, under **Messages** in the right-click menu.

**Answer Claude Code here**, **Answer Codex here** and **Show their buttons** are off until you turn them on under **Messages**.

- *Claude Code:* this adds a small helper to Claude Code's settings (`~/.claude/settings.json`), after saving a copy next to it, and takes it out again when you turn it off. You get Claude's questions, its requests to run or change something, and, in the Claude desktop app, a reminder when a task ends with a question. Nothing is ever allowed without your click, and what's too long to show in full can only be allowed in Claude. Questions stay for 90 seconds and never leave your PC. When a task ends with a question, the notch shows it with a button that opens Claude, because Claude Code only accepts that answer there.
- *Codex:* this adds the same kind of helper to `~/.codex/hooks.json`. Codex asks you once to trust it, under its Hooks settings. You then get its requests to run or change something.
- *Other apps:* Windows doesn't hand out these buttons, so Notch reads them from the file where Windows keeps your notifications, without changing it. Some apps only listen to Windows itself, and notifications you type a reply into can't be answered here. Those show without buttons, and a click opens the app as before.

The new Alt+Tab has to listen for its keys, because Windows keeps them for itself. It ignores all other keys, saves nothing, and stops listening during fullscreen games.

Clips are MP4 files at up to 60 fps, saved in `Videos\Notch Clips`.

## The bottom bar

Right-click the notch and pick **Notch and bar > New bar instead of Windows' one**. It's off until you do.

| Do this | To |
|---|---|
| Click the Start button | see your pinned apps, recent files and all your apps, or type to search. It also does sums (`48 * 12`) and units (`5 km to miles`) |
| Click the network icon | open quick settings: Wi-Fi, Bluetooth, sound output, brightness, volume, dark mode, screenshot and more |
| Click the clock | open the calendar: the month on the left, that day's plans on the right. **+** adds an event, a click on one changes or deletes it, and Kuppo reminds you in the notch. The gear lists your calendars. Scroll to change the month. **Earlier notifications** at the bottom lists what came in: click one to open its app, or clear them |
| Click the speaker | open the sound mixer: drag a slider, scroll on it, or click an app's icon to mute it |
| Look at the battery, on a laptop | see how full it is. A click opens Windows' battery settings |
| Click the small arrow | see the small icons of apps in the background |
| Look at an app's icon | see how many new messages wait in it. The number goes when you open the app |
| Right-click an app | pin it, move it, or close its windows |
| Right-click an empty spot on the bar | choose whether apps fill the whole screen or stop above the bar, or turn the bar off |

The bar takes the color of your current song. The Windows taskbar comes back when you turn the bar off or quit Notch.

## Widgets

Open the notch and pick a tab. Click the gear at the bottom right to choose what shows: switch off whole tabs, or open one and pick its widgets. **Just the basics** leaves your music, batteries and clips. Switch off Home as well and the clips go too. The music player is bigger when there are no widgets below it. Right-click the notch and open **Widgets** for the same list of widgets.

| Tab | Widgets |
|---|---|
| Home | timer, focus, copied things, to-dos, clips, the week, your next event |
| Time | timer, focus (Pomodoro), stopwatch, countdowns, break reminders, world clocks, week, progress |
| Day | to-dos, notes, shelf, clipboard list, calendar, lyrics, screen time, timeline, and Kuppo's hats |
| Tools | app search, screenshot, colour picker, units, currency, recent files, storage, recycle bin, wallpaper |
| AI | agents at work, Claude plan limits, Claude Code tokens, Codex, DeepSeek, and shortcuts to Cursor, Gemini, Grok, GLM and OpenCode. **Add or remove** under All limits picks what shows there |
| Online | GitHub, Gmail, YouTube, Plausible, DataFast, Dub, and shortcuts to X, Instagram and Search Console |

## Clips and privacy

- **You choose the sound in clips.** *Discord only* records the people you're with, evened out so quiet friends can be heard, and leaves out games, music and other apps. It works with the Discord desktop app. *Everything I hear* records all apps. Switch any time by right-clicking the notch.
- **Your microphone is never recorded.** If the voice trigger is on, the microphone is open so Windows' built-in offline speech engine can listen for the phrase. The sound is not stored or sent anywhere.
- **The last minute lives in memory** and reaches your disk only when you save a clip.
- **Offline until you connect something**, apart from looking for new versions. Widgets that use the internet (currency, calendar, GitHub, Gmail, YouTube, DeepSeek, Plausible, DataFast, Dub) are off at first. Each one contacts only its own service, and only while the notch is open on a page that shows it, or when you open the calendar on the bottom bar. The one exception is the meeting check below, if you turn it on. Events you add are saved on this PC only. Your keys are kept in Windows Credential Manager.
- **Updates:** every half hour, Notch asks GitHub whether there is a new version. Kuppo tells you once, and reminds you once a day while it waits. Nothing about you goes along, and nothing is installed without your click. Turn it off under **Notch and bar > Tell me about new versions**.
- **Downloads:** Notch looks at the names and sizes of new files in your Downloads folder, never at what's in them. Programs and other files that could run something only get a **Show in folder** button. Turn it off under **Messages > Show downloads**.
- **Meetings:** links in messages and in events on this PC are found on your PC. If you use a private calendar link, **Messages > Offer to join meetings from my private calendar** looks at that calendar every 15 minutes, also while the notch is closed. It's off until you turn it on.
- **Lyrics** come from [lrclib.net](https://lrclib.net). While they are on, each song's title, artist and length are sent there, and nothing else.
- **AI agents:** Notch reads the chat files these apps keep on your PC to see how each chat stands. Nothing is copied or sent.
- **The button for the game card:** Notch looks only at the one you chose, and only during fullscreen games. Your game gets the press too. While you choose a button, Notch looks only at those you can pick, never at letters. Nothing is put into the game. The card can't show over a game that takes the whole screen for itself (exclusive fullscreen); choose borderless there. Turn it off under **Notch and bar**.
- **Typing:** Kuppo only notices that something was pressed, never which keys. That is also why scrolling can set him off. Turn it off under **Notch and bar**.
- **The shelf** remembers where your files are, not the files themselves. Links and text on it are saved on your PC until you take them off.
- **Desktop icons:** with the new bar on, Notch remembers where your icons are, on this PC only, because Windows moves them when its own taskbar goes and comes back.
- **Search** looks at the names of your files, never at what's in them. It makes its list when you open it, keeps it in memory only, and sends nothing anywhere, unless you pick **Search the web**. Turn it off under **Notch and bar > Search from anywhere**.
- **Cut clips are copies.** They wait in your temporary files until you paste or drop them, and are removed after two days. **Save** puts one next to your other clips.
- **The microphone and camera light only reads Windows' own list** of which app uses them. It never listens or looks. Notch's own voice trigger isn't shown there, as it has its own switch.
- **Bookmarks are only read when you open the search,** from Chrome, Edge, Brave, Vivaldi, Opera and Chromium, and stay on this PC.
- **Text and QR codes are read on your PC,** by Windows' own text reader and a small built-in one for codes. The picture of your screen stays in memory only until you've marked something, and a link never opens by itself.
- **The clipboard list lives in memory** and is gone when Notch closes, except for text you choose to keep. It skips what password managers mark as private.
- **Widgets keep their data on your PC**, in `%APPDATA%\Notch`. Screen time is off until you turn it on, and stores app names and times only, for a week.
- A small log (`%TEMP%\notch.log`) holds errors, the name of the microphone in use, matches or near misses for the voice phrase, and how loud each clip's sound was. Never other speech.

If you share clips, ask the people in the call first: their voices may be in them.

On first start, Notch asks whether to turn clips and the voice trigger on. Both are off until you tick them, and you can switch them later from the right-click menu. With clips off, neither the screen nor the microphone is used.

## Building

Set up [Rust](https://rustup.rs):

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu --profile minimal
rustup default stable-x86_64-pc-windows-gnu
rustup target add x86_64-pc-windows-gnullvm
rustup component add rust-mingw --target x86_64-pc-windows-gnullvm
```

Then, in this folder:

```powershell
cargo build --release
```

The app is `target\x86_64-pc-windows-gnullvm\release\notch.exe`, a single file you can put anywhere.

Run the tests with `cargo test`. The voice test only checks real recordings if `NOTCH_WAVS` points to a folder of `.wav` files: names starting with `yes` must trigger the phrase, names starting with `no` must not.

`build.sh` does the same from Git Bash, but keeps the build output in the temp folder. `release.sh` makes the file for the releases page, in `dist`. GitHub Actions runs it for each version tag: see [making a release](docs/signing.md).

## How it's put together

| File | Job |
|---|---|
| `src/main.rs` | window, input, animation, alerts, menu |
| `src/bar.rs`, `src/mixer.rs` | the bottom bar, its Start menu and the sound mixer |
| `src/switch.rs`, `src/thumbs.rs` | Alt+Tab and the live pictures of windows |
| `src/spot.rs`, `src/find.rs` | the search from anywhere, and its list of files |
| `src/kuppo.rs`, `src/hats.rs` | Kuppo, who lives in the notch, and what he wears |
| `src/shelf.rs` | dragging things onto the notch and out again |
| `src/lyrics.rs` | finding the words of a song |
| `src/update.rs` | looking for new versions and installing them |
| `src/messages.rs` | new messages, from Windows' notifications |
| `src/ask.rs` | questions from Claude Code and Codex: the helper they run, the way to the notch, and their settings |
| `src/agents.rs` | how the Claude Code, Codex and Cursor chats on this PC stand |
| `src/buttons.rs` | the buttons in other apps' notifications |
| `src/quiet.rs` | keeping Windows' own notifications quiet, and undoing it |
| `src/calendar.rs`, `src/bar/day.rs` | the calendar behind the bottom bar's clock: the month, and a day's events with their form |
| `src/events.rs` | events on this PC, and reminders |
| `src/quick.rs` | what quick settings show and change |
| `src/taskbar.rs`, `src/tray.rs` | open windows, pinned apps, small icons, and the Windows taskbar |
| `src/icons.rs` | keeping the desktop's icons in place while the Windows taskbar goes and comes back |
| `src/menu.rs`, `src/glass.rs` | right-click menus and the glass effect |
| `src/render.rs` | drawing |
| `src/panel.rs` | the widgets: tabs, pages, clicks, typing |
| `src/motion.rs` | animations in the panel |
| `src/store.rs` | timers, to-dos and notes, and saving them |
| `src/online.rs`, `src/ics.rs` | connected services, AI limits, calendars |
| `src/tools.rs` | search, units, currency, wallpaper and other tools |
| `src/media.rs` | what's playing, and controlling it |
| `src/orders.rs` | commands typed into the search, and bookmarks |
| `src/inuse.rs` | who uses the microphone or camera, and muting |
| `src/copies.rs` | the clipboard list |
| `src/battery.rs` | battery levels |
| `src/reader.rs` | copying text and QR codes from the screen |
| `src/detect.rs` | finding the mouse and headset |
| `src/record.rs` | screen and Discord sound, saving clips |
| `src/cut.rs`, `src/trim.rs` | cutting and shrinking clips, and the card for it |
| `src/cursor.rs` | the mouse pointer in clips |
| `src/voice.rs` | the voice trigger |
| `src/setup.rs` | the first-start window |
| `src/sound.rs` | microphone and output lists, the "clip saved" and message sounds |
| `src/system.rs` | time, settings, start with Windows |
| `build.rs` | icon and version details of the exe |

## Code signing policy

Releases aren't signed with a certificate yet, which is why Windows may warn you about the file. You can still check that your download is the real one:

- **Compare its fingerprint:** run `Get-FileHash Notch.exe` in PowerShell. The result must match the SHA-256 on the [release page](https://github.com/jughead-z/kuppo-notch/releases/latest).
- **Check where it was built:** with the [GitHub CLI](https://cli.github.com), run `gh attestation verify Notch.exe --repo jughead-z/kuppo-notch`. It confirms that [GitHub Actions](.github/workflows/release.yml) built the file from the source in this repository.

Who is responsible for a release, and what Notch does with your data:

- **Committer, reviewer and approver:** [jughead-z](https://github.com/jughead-z). Changes from anyone else are reviewed before they are merged, and each release is approved by hand.
- **Privacy policy:** Notch collects no data about you. On its own it only asks GitHub for new versions, which you can turn off. Everything else that goes online does so after you turn it on or connect it. [Clips and privacy](#clips-and-privacy) lists what each part sends, and to whom.

## Known limits

- The bottom bar shows on your main screen, also when the notch is on others.
- Memory use is about 120 MB with the bottom bar on and clips off. Clips need more, mostly for the recorded minute.
- Search leaves out hidden files, the folders of Windows and of programs, and network and USB drives.
- Muting every microphone also keeps "notch clip it" from being heard. `Ctrl+Alt+C` still works.
- Text on the screen is read in the languages Windows has a text reader for on your PC. Very small letters can come out wrong.
- Bookmarks from Firefox aren't found yet.
- While search is on, `Alt+Space` no longer opens a window's own small menu.
- The voice trigger is strict, so that talk and laughter don't save clips. It can miss you, especially with an accent, with noise, or in the middle of a sentence. If it keeps missing you, right-click the notch and pick **Voice trigger > Relaxed**, which clips by mistake more often.
- Gmail, YouTube, calendar, DeepSeek, Plausible, DataFast and Dub are new, so expect a few rough edges.
- Lyrics need a player that tells Windows the song's length, and not every song has them.
- Answering Codex is new. Cursor chats show how they stand, but are answered in Cursor.
- Protected video, such as some streaming services, may be black in clips.
- Join sounds, notifications and streams from Discord are recorded along with the voices.
- *Everything I hear* follows Windows' default outputs. An app set to play somewhere else, other than Discord, is left out.

## Credits

The battery protocols were documented by the HyperHeadset and Attack-Shark-Battery-KDE projects.

## License

Copyright © 2026 [devcriss](https://github.com/jughead-z) and Kuppo Notch contributors. Kuppo Notch is licensed under the [GNU General Public License, version 3 only](LICENSE) (GPL-3.0-only): you can use, change and share it. If you share your own version, share its code under the same license.
