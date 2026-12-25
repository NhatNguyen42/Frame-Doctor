# Frame Doctor

Finds out why a game lags. You start it, play for a minute or two where the game runs badly, and
it tells you in plain words what held the game back, what caused each stutter, and what helps.

For Windows 10 and 11, written in Rust. One program file, nothing to install:
**[download FrameDoctor.exe](../../releases/latest)**.

![A report: what set the pace of the game, and what caused each stutter](docs/report.png)

## Find the lag

1. Open `FrameDoctor.exe` and allow the administrator rights. Windows shares its frame
   measurements only with administrators. The question says "unknown publisher", because the file
   is not signed. On a PC that downloaded it, Windows may first show a blue warning: *More info*,
   then *Run anyway*.
2. Press **Start** and switch to your game. A sound tells you that the recording runs. In the game,
   `Ctrl+Shift+F10` starts and stops it as well.
3. Play where it lags. Press `Ctrl+Shift+F11` the moment you feel it, and the report looks at that
   spot first.
4. A second sound means it is done. Go back to Frame Doctor and read the report.

The report names

* **what sets the pace**: graphics card, one processor core, all cores, a frame limit, the screen
  (VSync), or another program,
* **what caused each stutter**: loading from the disk, the game's own work, the graphics card,
  shaders being built, too little RAM, another program, a driver, heat or power limits,
* **what to do about it**, with the measured numbers behind every statement.

You can keep recordings, compare two of them (before and after a change), and save a report as a
web page, a table (CSV) or a file that Frame Doctor opens again on another PC.

## The other pages

* **PC check-up** looks at Windows settings, drivers, memory, disks and programs in the background.
  From the Windows log it lists every sudden stop of the PC with its time and likely reason, errors
  of the graphics driver, and which disk had trouble. It only reads. Settings change when you press
  the button next to them, and can be changed back.
* **Game prep** closes or slows down programs you do not need while playing, frees RAM, switches to
  the fastest power plan and pauses a few Windows services. You see the list first and choose.
  Programs are asked to close, so you can still save your work. *Put everything back* restores all
  of it, by itself when the game closes if you like.

## What it does not do

* It does not touch the game: no code inside it, no reading of its memory, no overlay, no driver of
  its own. It reads the events Windows records anyway, the way Intel's PresentMon does.
* It sends nothing anywhere. The only packets are two tiny connection tests per second while
  recording (your router and 1.1.1.1), which you can switch off.
* It ends no program by force unless you confirm it for that program.

Settings and recordings are in `%LOCALAPPDATA%\FrameDoctor`. To remove Frame Doctor, delete that
folder and the program file.

## Building it

Rust with the MSVC tools, and the Windows SDK for the icon.

    cargo build --release -p fd-app      # target\release\FrameDoctor.exe
    cargo test

| Folder | What is in it |
| --- | --- |
| `crates/fd-core` | The diagnosis, without anything of Windows in it: what limits a game, what a stutter came from, the texts of the report and of the check-up |
| `crates/fd-win` | Everything that talks to Windows: the measurement, sensors, system facts, game prep; and `fdcli`, the same from a command line |
| `crates/fd-app` | The app with its window |
| `crates/fd-lab` | A small test game that lags in 17 different ways on request |

`target\debug\fdcli lab` runs the test game through all its problems and checks that the diagnosis
names each one. It needs administrator rights and the PC for itself for about four minutes.

Work of others in here: see [THIRD_PARTY.md](THIRD_PARTY.md).
