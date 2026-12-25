# Respawn user guide

Checked against Respawn **0.1.0** (Windows). Respawn gathers your game libraries into one cover grid,
launches games, tracks play time and switches audio profiles.

## Install

From the [Releases page](https://github.com/duchuynguyen93/respawn/releases):

- `respawn-x.y.z-windows-x64-setup.exe`: installs for the current user only, no administrator rights
  needed. A desktop icon is optional.
- `respawn-x.y.z-windows-x64-portable.zip`: unzip and run `respawn.exe`.

The build is not code-signed. If Windows SmartScreen shows "Windows protected your PC", click
**More info**, then **Run anyway**.

## First run

Respawn scans for games from **Steam, Epic, GOG, Ubisoft and Battle.net**. They appear after the
first scan. The interface follows your system language (English or Vietnamese); change it in
**Settings**.

- Steam somewhere unusual: set **Settings → Steam folder** (empty means automatic detection).
- A game that is not found: click **Add game** and pick its `.exe`.
- After installing games: **Settings → Rescan library**.

## Library

- Search with the box, or press **Ctrl+K**.
- Sort by **Recent**, **A–Z** or **Time**; filter by store or favorites.
- Select a game to see its total play time, last 14 days and last session, and to press **Play**.
- In the same panel: **Favorite**, **Hide** (undo with **Settings → Unhide all**), rename (Enter to
  save, leave empty for the original name), pick an audio profile and Game Mode, and
  **Remove from library** for games you added yourself.

Play time is counted while Respawn is running (window open or in the tray). It checks running games
every 3 seconds by default; change this with **Check running games every** (2–10 s).

## Audio

The **Audio** page lists output and input devices (click one to make it the default), a live mixer
for apps that are playing sound, and **profiles**.

1. Click **New profile** and name it.
2. Under **Starts when**, choose a **Game** or an **App** (an exe name such as `obs64.exe`).
3. Pick the output and input (or **Keep current**) and add app volumes.
4. Leave **Restore when closed** on if you want the old settings back afterwards.

## Game Mode

Off until you switch it on. While a game runs it can change the power plan, turn HDR on or off
(experimental), close apps (and reopen them afterwards) or lower the priority of apps, then put things
back. **Try now** lets you test it without a game. Each game can follow the global switch, force it
on or force it off. Windows system processes, game launchers, anti-cheat services and graphics driver
software are protected.

Closing apps is polite, but **save your work first**.

## Save backup

Off until you turn on **Settings → Back up game saves**. Turning it on downloads save locations from
the Ludusavi manifest (about 18 MB, refreshed weekly).

- A backup is made 15 seconds after a game closes, only if something changed. **Back up now** does it
  by hand.
- Backups go to `Documents\Respawn Backups` unless you change the **Backup folder**.
- **Backups to keep** is per game (default 10); older ones are deleted.
- If Respawn does not know a game's save folder, use **Add folder…** in the game panel.
- To restore: close the game, choose **Restore…**, then **Restore now**. Respawn first saves the
  current files as a "before restore" backup.

The save location data comes from PCGamingWiki (CC BY-NC-SA 3.0) and is for personal,
non-commercial use.

## Gacha history and HoYoLAB

These are for Genshin Impact, Honkai: Star Rail and Zenless Zone Zero.

- **Gacha:** open the wish history page in the game and Respawn saves it, or press **Sync now**. If
  the game folder is not found, point to it. **Export UIGF** writes the history to a file. The game
  servers drop records after about 6 months.
- **HoYoverse → Daily notes:** sign in by pasting your HoYoLAB cookie (the page lists the steps). It
  shows stamina, dailies and expeditions, and can notify you. **Check in now** does the daily
  check-in. **Auto check-in** is off by default: HoYoverse is strict about automation, so it may put
  your account at risk. Treat the cookie like a password; Respawn stores it encrypted for your
  Windows user where supported.

## Tray and startup

**Close to tray** is on by default: closing the window keeps Respawn running. Click the tray icon to
open it; right-click for **Open Respawn** and **Quit**. **Start with Windows** starts it minimised
to the tray.

## Where your data is

| Location | Contents |
|---|---|
| `%LOCALAPPDATA%\Respawn` | settings, library metadata, play sessions, audio profiles, gacha history, covers, `respawn.log` |
| `Documents\Respawn Backups` | save backups (default) |

**Settings → Open data folder** opens the first one.

## Updating

Respawn has no built-in updater. Quit it from the tray, then run the newer setup.

## Uninstall

Uninstall from Windows Settings → Apps. This removes the program and the "Start with Windows" entry
and **keeps both folders above**. Delete them by hand if you want them gone. To remove the saved
HoYoLAB cookie but keep the rest, **Sign out** on the HoYoverse page first. Portable version: turn
off **Start with Windows** first, then delete the folder.

## Questions and problems

**A game is missing.** Press **Rescan library**, check the **Steam folder**, or add the `.exe` with
**Add game**. Check whether it is hidden (**Unhide all**).

**Play time is not counted.** Respawn must be running while you play. A shorter **Check running
games every** interval notices a game sooner.

**The audio profile did not switch.** Check the profile's trigger (the right game or exact exe name)
and that the chosen device is connected.

**Game Mode did nothing.** It is off by default: switch it on, or set the game to **On**. HDR needs a
display that supports it.

**No save files found.** The game may not have saved yet, or keeps saves elsewhere: add the folder by
hand.

**Gacha says the history link has expired.** Open the history page in the game again, then
**Sync now**.

**HoYoLAB rejects the cookie, or notes are unavailable.** Sign out and paste a fresh cookie. For
"Real-time Notes is off", turn it on in HoYoLAB's Battle Chronicle, then **Refresh**.

**Reporting a problem.** **Settings → Copy diagnostics** puts version, counts, warnings and the last
log lines on the clipboard. It contains file paths, so read it before you share it.
