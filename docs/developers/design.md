# Nori Seasons: the design language

Nori Seasons is how every nori client looks and behaves. This page holds its rules. Read it before you
change anything a user sees, on any client, and check each screen against it before you show it.

Android is the reference, and the desktop app, the web, the terminal app and the iPod app follow it.
They make Android's choices: what a screen holds, its pages and sub-pages, its sheets and back steps,
its flows and its words. They do not flatten, merge or restructure them. Only the layout fits the platform. A wide window
gets a layout made for it, not a phone screen scaled up. A structure changes only where it plainly works
better on a big screen, and the change says why.

nori has one look. It offers no visual customization, and it adds no option that only a few people would
use: such options clutter the screen for everyone else. A niche need goes into a plugin. A visual change
lands only when it is plainly better.

## Tokens

Every size, inset and radius comes from the client's tokens. A value is never typed twice: an inset that
must line up with another is derived from it, so the two cannot drift apart.

| Client | Where the tokens live |
|---|---|
| Android | `ui/Theme.kt` and `ui/Design.kt`: `Space`, `Radius`, `GROUP_INSET`, `SHEET_SIDE` |
| Desktop | `crates/desktop-ui/ui/app.slint`: `Frame`, `Chrome`, `Theme`, `page-gutter` |
| Web | `web/src/app.css`: `--gutter`, `--gap-*`, `--r-*`, `--inset` |
| All | the seasons' colors, in `crates/look/src/theme.rs` |

## Edges and alignment

Misaligned edges are the most common way a screen looks sloppy. Every element in a column ends at the
same distance from the edge.

- Two kinds of edge exist in a column: the outer edge of plates, pills, chips and buttons, and the start
  of words. Each lines up from the top of the column to the bottom. On Android's sheets the outer edge
  is `SHEET_SIDE` (6 dp) from the sheet's side, and words start on `Space.gutter` (20 dp).
- A second row of controls under a first one shares its edges and its width. A pill over another pill
  has the same edges as the pill under it.
- A row of choices (chips, a segmented choice) fills the row's width, on one line. A ragged or wrapped
  row of buttons is wrong. When the choices do not fit, use a list or a picker.
- Vertical gaps follow one rhythm per surface: the same gap between blocks, a smaller one between a
  label and what it names.
- A glyph at a row's end sits at the row's end and is centered on the row vertically, whatever the length
  of the title.
- Nested corners are concentric: the outer radius is the inner radius plus the inset between them.
- A dialog's padding is small and the same on every side: 16 px (`DIALOG_PAD`, `--pad-dialog`, the
  desktop's `Dialog.pad`). Under a row of text actions it is 6 px, because their own padding makes up the rest.
- A dialog's corner is concentric with a cover in its corner: the cover's 8 px radius plus the 16 px
  padding, 24 px. Compute a radius from the tokens. Never pick one by eye.
- A lone main button is centered under its content, never at the left.
- A column narrower than the page is centered in it. On a wide window it is centered in the top bar's and
  the player's column where it fits. Nothing sits at the left beside an empty band.
- A cover that should touch an edge touches it. A cover that moves (burn-in protection) grows enough to
  leave no gap.

## Paper and color

- Every page is its season's paper: Spring, Summer, Autumn or Winter, marked 春 夏 秋 冬, in Day, Night
  or Midnight. Five roles carry it: page, surface, ink, accent and on. Every other gray is a fixed share
  of ink.
- No shadows on chrome. A step of paper and a hairline set surfaces apart.
- Appearance has four modes: System, Day, Night and Midnight (`ThemeMode`). Midnight is true black and
  turns cover colors off. Cover colors are otherwise always on. There is no separate pure-black or
  cover-colors setting.
- A theme or appearance switch repaints every surface, open sheets and the full player included.
- One accent, only for "you, now": the current tab, the song playing, a lit shuffle or repeat, a liked
  seal, a focused field. A selected row is raised, never filled with the accent. Another device playing
  is ink, not the accent.
- A neutral main action (Copy link, Pair) is the ink plate. Stopping something you pay for (Stop monthly
  support) is Spring's rose in every season: its words, glyph and a faint plate.
- Quiet glyphs in one place share one gray. A glyph takes the ink of the row it sits in. The seal is ink
  beside the full player's title, and quiet in the mini player and the bar.

## Shapes and parts

- Covers, cards and grouped rows, sheets and popovers, and pills each have their radius, from the
  tokens.
- Screens are built from the client's own parts (`ui/Design.kt` on Android). No raw Material widgets
  (`Button`, `FilterChip`, `OutlinedTextField`, `Divider`), no ripple press circle, no stock-looking
  button. On Android, no liquid-glass imitation. Measure before adding blur or a per-frame effect.
- A favorite is the seal 好, never a heart.
- Inter for everything. Literata only for what a page is called.
- Fonts render the same in every toolkit: the same face and weight, with the blur where the design has
  one.

## The players and the chrome

- Navigation and the player are one outlined pill each, with the page blurred inside. Content scrolls
  under them.
- On wide screens, Back keeps its place before Home. Dim it on Home. Reserve the corner for the
  window controls, including when the sidebar is open.
- In the full player, line up the first tab's icon with the lyrics, device icons and queue covers.
  Keep Autoplay and Automix together on the left and Shuffle and Repeat on the right.
  On wide screens, the cover and seek bar share both edges, even on pause. Back stays at the
  left margin, below the window controls when they occupy that corner.
- When another device plays, keep the artist and album links in the wide player. The device button
  names the output.
- The transport is ink. Secondary words and controls that are off are the quiet ink.
- The seek bar is a 22 % ink track, an ink fill and an accent playhead. The mix out of the song, once
  planned, is 45 % ink on the track.
- The side panel (devices, lyrics, queue) is a sidebar at the window's right edge, from top to bottom.
  It is on the page's paper, with a hairline for its edge. Its tabs are level with the top pill. It shows from a window
  1000 px wide, the desktop's least. It slides in from the edge, and the page's column narrows with it.
  The pills slide along to stay centered on the page, all on one curve. The pills fold by their own width:
  the tabs' names, the search field and the volume go first. A narrower browser window floats the panel
  over the page as a sheet, and a press on the page closes it. Esc closes it either way.
- Other panels float as sheets over the page. Settings of something listed in the side panel open in a
  centered dialog, not inside the panel.
- A shelf that scrolls sideways shows whole cards only on a wide window, as many as fit between the
  gutters.
- A wide Settings has a rail of categories beside the page, and every sub-page keeps it. As the
  sidebar takes that room, the settings slide across and the categories wrap under the title.
- A wide page is not a phone list stretched: track lists keep a reading width, and covers stay in
  proportion to the window.

## Nothing moves under you

- Controls people press all the time stay in place when panels open, data arrives or a text is long:
  the transport, the top bar, search and shuffle.
- A line that can be missing keeps its room with real content, not an empty spacer. A song with no album
  shows "Single", which opens that release.
- A list item reserves its height. A two-line name does not push the rows under it.
- A control that comes and goes with a device (a plugin's headphone button) does not move its neighbors.
- A sheet or a dialog opens at its final size. It never grows and then shrinks to its content.
- A page reached from a tile opens on what the tile showed: its cover, even at a low resolution, and its
  title.
- Coming back to the app shows the current state at once, with no catch-up animation.

## Values arrive whole

- A value that arrives in steps (a mix being planned, a page filling, a list's length) shows once it is
  final and then stays. Nothing half-done flashes first, and nothing shows for a moment and goes away.
- The one stand-in is the `sketch` placeholder: quiet ink, shaped as the items it stands for. It
  shimmers only with Motion Full, and only while a page reads past the core's quick-load time. The
  answer fades in over it.
- A slow job shows that it is working, with a bar, and the time left when it is long.

## Motion

- Nothing animates unless the user touched it. The exception is a page's newer answer replacing what it
  showed, such as its saved copy or a refresh. Its items move to their places, come and go (`itemMotion`).
- A move the user starts always plays the same way. A cover change always shrinks, slides and grows.
- An action shows its feedback before its surface closes: a seal set from a menu animates before the
  menu goes.
- nori's Motion setting, not the system's, turns flourishes into direct changes.

## Sheets, dialogs and notices

- Menus and dialogs draw above the blur under them, and the blur stays.
- An action that destroys something or reaches far asks first, in a dialog. The dialog says what happens
  and what does not ("removes it from this device only").
- A flow that needs one choice (a new playlist's name, a jam's invite setting) gets a short dialog with a
  sensible default filled in.
- Direct manipulation beats a dialog: profiles go into a group by dragging, with no group editor.
- Rare options sit behind an **Advanced** entry. An option with fields of its own (a proxy) is a row that
  opens its own dialog.
- A secondary setup (which Home rows show, in what order) is a sub-page, as on Android, not rows spread
  through Settings.
- A notice carries no buttons. Its action lives where the thing is managed. One event gives one notice.
- Nothing is hidden behind a "…" menu to save room. A crowded row loses what few people use, or the
  layout changes. Holding an item does what its "…" button does.

## Lists and items

- Song and content lists are rows on the page's paper, with no hairline between song rows. Rows grouped
  on a plate are only for settings-like pages.
- The same object has the same interactions everywhere: every cover, card, header and row of an album,
  artist or song opens the same menu.
- An item names its source with the profile's picture in the corner of its cover, not with a text label.
  A remote item shows only the cloud.
- An item that cannot be used here is grayed out, not hidden.
- A filter or a toggle does not make content blink away. What it removes leaves with `itemMotion`, and
  what stays moves to its place. A choice between two states is one switch, not two chips.
- A user's order is never reshuffled by use. Profiles move only by drag.
- Catalogs are grouped by kind for browsing. What is installed is one plain list.
- No screen is empty. Home fills from what the source offers. A page with nothing on it offers the next
  step (Import playlist on an empty Playlists page).
- Nothing repeats what the page already says. An artist's album cards show the year, not the artist. A
  song's menu does not offer the page it is on.

## Words

- Short and plain. A title names the thing, and a control says what it does.
- A page's title stands alone: no line of explanation or reassurance under it, on any page, the first run
  included.
- Settings say only what is not obvious from their name (a state, a cost), never what the setting does.
- A failure says why, in plain words, from a reason the core gives: not reachable, timed out, refused.
  Never a bare "failed".
- A secret (a password) is masked.
- Formats are written as the album page writes them, not in capitals.
- The core returns data and enums. The words live in each client (see [Translations](translations.md)).

## Showing UI work

- Before a change to what users see lands, show screenshots of every client it reaches, Android's first,
  and mp4 recordings where it moves. Combine them into one labeled image where you can, scrolled far
  enough to show the whole page. Say which shot is which.
- Use the change before you show it: click through its flows and back steps on a real build.
- Desktop and web checks run headless on the Linux test machine, never on the development Mac's screen.
- A client nobody could run gets no screenshot, never another client's in its place.
- Before a redesign, look at how the big music apps solve it, and stop short of clutter on either side.
- Once a design is chosen, the code of the other options goes.
