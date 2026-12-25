<div align="center">
  <img src="./assets/logo.svg" alt="" width="104" />
  <h1>starfall-dock</h1>
  <p><b>A macOS-style dock and top bar for Windows, in pure Win32.</b></p>
  <p>It takes the place of the Windows taskbar: your pinned and open apps at the bottom; the clock, tray, system status and current song at the top. Written in Rust, with no GUI framework and no browser engine.</p>
  <p>
    <img src="https://img.shields.io/badge/Rust-2024-303030?logo=rust&amp;labelColor=161616&amp;logoColor=white" alt="Rust, 2024 edition" />
    <img src="https://img.shields.io/badge/Windows-11-303030?labelColor=161616" alt="Windows 11" />
    <img src="https://img.shields.io/badge/UI-Win32-303030?labelColor=161616" alt="Win32 UI" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-303030?labelColor=161616" alt="MIT license" /></a>
  </p>
  <p>
    <a href="#-getting-started"><b>Getting started</b></a> ·
    <a href="#-configuration">Configuration</a> ·
    <a href="https://github.com/evanbnett/starfall-dock/issues">Issues</a>
  </p>
</div>

## <img src=".github/icons/layout-grid.svg" width="20" height="20" alt="" /> Features

### <img src=".github/icons/panel-bottom.svg" width="16" height="16" alt="" /> Dock
- Shows the apps you already pinned to the taskbar, Store apps included, and updates when you pin or unpin one
- Open apps without a pin join them while they have a window, and a dot marks what is running
- Icons grow under the cursor, and the dock hides itself when you are not using it
- Recycle Bin and Show desktop, always at hand

### <img src=".github/icons/panel-top.svg" width="16" height="16" alt="" /> Top bar
- Clock, network, volume and battery, with the details in a tooltip
- The current song from any app that uses the Windows media controls, with its cover and a live equalizer
- System tray icons, folded behind an arrow
- A power menu to lock, sleep, hibernate, sign out, restart or shut down

### <img src=".github/icons/layers.svg" width="16" height="16" alt="" /> Integration
- Hides the Windows taskbar while it runs and puts it back on exit, even after a crash
- Steps aside for fullscreen games and video
- Can reserve its space, so maximized windows stop at its edge
- Its own context menus, with rounded corners and an acrylic background

## <img src=".github/icons/mouse-pointer-click.svg" width="20" height="20" alt="" /> Controls

| Where | Action | What it does |
|---|---|---|
| **App icon** | Click | Opens the app, brings it to the front, or minimizes it. With several windows, moves on to the next |
| | Right click | Lists its windows, opens another, runs it as administrator, shows its file or closes it |
| | Drag something over it | Brings the app to the front so you can drop it there |
| **Song** | Click | Open the song card: cover, progress and controls |
| | Middle click | Play or pause |
| **System status** | Click | Opens quick settings |
| | Scroll | Changes the volume |
| | Middle click | Mutes |
| **Clock** | Click | Opens notifications and the calendar |
| **Empty area** | Right click | Opens the dock menu: auto-hide, top bar, taskbar, start with Windows and exit |

> [!NOTE]
> The menus and tooltips are in Spanish for now.

## <img src=".github/icons/download.svg" width="20" height="20" alt="" /> Getting started

Requires **Windows 11** and **Rust 1.88+** with the MSVC toolchain and the Windows SDK, both part of the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/).

```powershell
git clone https://github.com/evanbnett/starfall-dock
cd starfall-dock
powershell -ExecutionPolicy Bypass -File install.ps1
```

The script builds the dock, installs it for the current user and starts it. It needs no administrator rights. Run it again to update.

To uninstall, use **Settings › Apps** or:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall
```

Your settings are kept.

### Run without installing

```powershell
cargo run --release
```

## <img src=".github/icons/sliders-horizontal.svg" width="20" height="20" alt="" /> Configuration

Click the dock icon in the tray, or choose **Ajustes…** in the dock menu, to change the size, the opacity and everything else while you see the result. The settings live in `%APPDATA%\starfall-dock\config.toml`, created on first launch. Changes apply as soon as you save the file.

| Key | Default | What it does |
|---|---|---|
| `autohide` | `true` | Hide the dock when it is not in use |
| `show_topbar` | `true` | Show the top bar |
| `hide_taskbar` | `true` | Hide the Windows taskbar while the dock runs |
| `hide_in_games` | `true` | Hide the dock and the top bar while a game is the active window, even if it is not fullscreen. Games are recognized by the list Windows keeps and by the folders of the stores |
| `games`, `not_games` | `[]` | Executables (`"game.exe"`) to correct what is detected. Written from the menu of the icon |
| `reserve_space` | `true` | Keep maximized windows from covering the dock. Only applies with `autohide` off |
| `show_trash` | `true` | Show the Recycle Bin |
| `show_desktop` | `true` | Show the Show desktop button |
| `icon_size` | `40` | Icon size at 100% scaling, from 16 to 256 |
| `dock_opacity` | `78` | How solid the background of the dock is, from 0 (transparent) to 100 |
| `topbar_opacity` | `78` | The same for the top bar |
| `dock_margin` | `0` | Gap between the dock and the edge of the screen, up to 100 |
| `topbar_height` | `30` | Height of the top bar, from 24 to 64 |
| `topbar_style` | `"full"` | `"full"`, `"floating"` or `"islands"` |
| `topbar_left` | `[]` | What goes on the left of the top bar, in order: `"start"`, `"search"`, `"window"`, `"previous"`, `"media"`, `"next"`, `"cpu"`, `"memory"`, `"tray"`, `"network"`, `"volume"`, `"battery"`, `"status"`, `"clock"`, `"desktop"`, `"settings"`, `"power"`. Whatever is in no list is not shown |
| `topbar_center` | `["media"]` | The same for the center |
| `dock_monitor`, `topbar_monitor` | `"primary"` | Where each bar is: `"primary"`, `"secondary"`, `"all"` or a number like `"3"`, counting the primary monitor first and the rest from left to right |
| `topbar_right` | `["tray", "status", "clock", "power"]` | The same for the right |
| `clock_date` | `"ddd d MMM"` | [Date format](https://learn.microsoft.com/windows/win32/intl/day--month--year--and-era-format-pictures) of the clock, or empty for no date |
| `clock_seconds` | `false` | Show the seconds |
| `topbar_percentages` | `false` | Show the volume and the battery with their percentage |
| `topbar_gap`, `topbar_radius` | `6`, `12` | Separation from the edges and corners of the top bar when it is not full |
| `topbar_text_size` | `100` | Size of the text of the top bar, in % |
| `dock_zoom` | `120` | Size of the icon under the mouse, from 100 to 200 % |
| `dock_gap`, `dock_radius` | `8`, `12` | Space between icons and corners of the dock |
| `dock_order` | `[]` | Order of the apps. Written when you drag an icon |
| `dock_effect`, `topbar_effect` | `"none"` | What is seen through each bar: `"none"`, `"blur"` or `"acrylic"` |
| `dock_color`, `topbar_color` | `"#18181c"` | Background colors |
| `text_color` | `"#ebebf0"` | Text and icons of the top bar |
| `borders` | `true` | Thin line around the bars |
| `animations` | `true` | Menus, panels and the song card open and close smoothly. Also off when Windows has its animations off |
| `tooltip_delay_ms` | `500` | Delay before a tooltip appears, up to 5000 |

## <img src=".github/icons/life-buoy.svg" width="20" height="20" alt="" /> Troubleshooting

**The Windows taskbar did not come back.** Quit the dock and run:

```powershell
& "$env:LOCALAPPDATA\Programs\starfall-dock\starfall-dock.exe" --restore
```

**Something else is wrong.** Start the dock with the `STARFALL_DEBUG` environment variable set, and it writes a log to `%TEMP%\starfall-dock.log`. It includes window and app names, so read it before sharing it.

## <img src=".github/icons/layers.svg" width="20" height="20" alt="" /> Architecture

One UI thread and one message loop that sleeps until something happens. Animation timers run only while something is moving, and slow work such as media and audio stays on helper threads.

| Area | Modules | Technology |
|---|---|---|
| Dock | `window`, `render`, `animation`, `drag` | Layered window, [tiny-skia](https://github.com/linebender/tiny-skia) |
| Apps and pins | `apps`, `taskbar`, `icons` | Windows shell, registry |
| Top bar | `topbar`, `tray`, `sysinfo`, `media`, `equalizer` | Shell messages, WinRT, WASAPI loopback |
| Menus | `menu`, `power`, `highlight` | Acrylic blur from DWM |
| Text | `text` | DirectWrite and Direct2D, set in Geist |
| Taskbar and startup | `appbar`, `winbar`, `autostart`, `shell` | AppBar API, a guard process |

```powershell
cargo test
cargo clippy --all-targets
```

## <img src=".github/icons/info.svg" width="20" height="20" alt="" /> License

Released under the [MIT license](LICENSE). The embedded [Geist](https://github.com/vercel/geist-font) font is under the [SIL Open Font License](assets/Geist-OFL.txt). The README icons come from [Lucide](https://lucide.dev) ([ISC](.github/icons/LICENSE)).
