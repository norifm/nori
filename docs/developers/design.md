# Nori Seasons: the design language

Use Android as the reference when you change a screen. Check the labels, controls, navigation
and what happens when you go back. Keep those consistent on iPhone, desktop, web and terminal.

Adapt the layout to the available space. On a wide screen, you can show more columns.
Keep the same pages and steps unless a different structure clearly improves the experience
on that screen. Explain any exception in the change.

Keep one visual design across clients. Avoid adding appearance options for individual tastes.
A plugin can provide specialized controls without adding them to everyone's settings.

## Tokens

Use the client's named sizes, insets and radii. Derive related measurements from the same
token so they stay aligned when it changes.

| Client | Where the tokens live |
|---|---|
| Android | `ui/Theme.kt` and `ui/Design.kt`: `Space`, `Radius`, `GROUP_INSET`, `SHEET_SIDE` |
| Desktop | `crates/desktop-ui/ui/app.slint`: `Frame`, `Chrome`, `Theme`, `page-gutter` |
| Web | `web/src/app.css`: `--gutter`, `--gap-*`, `--r-*`, `--inset` |
| All | the seasons' colors, in `crates/look/src/theme.rs` |

## Edges and alignment

Check two vertical lines down each column. The outside edges of buttons, chips and
groups should line up with one another. The text inside them should share a second edge.

- On Android sheets, use `SHEET_SIDE` (6 dp) for the outer edge and `Space.gutter` (20 dp)
  for the start of the text.
- Give stacked rows of controls the same width and align both ends.
- Stacked pills share one horizontal inset. When space gets tight, compact the whole group
  together. Size the active underline from the label. At narrow widths and just across a wrap,
  compare the first visible letter of each row and both ends of the underline against the text.
  Equal button bounds can still hide different padding.
- Keep short choices on one line when possible. For four choices that need two lines, use
  two equal columns. Put long lists such as EQ presets in a picker.

- Vertical gaps follow one rhythm per surface: the same gap between blocks, a smaller one between a
  label and what it names.
- Center the visible title on its buttons and search field. Check a rendered line with and without
  descenders, since Literata sits low even when the layout boxes share a center.
- Select the last tab, narrow the window, then widen it again. Keep the selected label and
  underline visible after each resize. Check that the mouse wheel can still reach the first tab.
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

Each season (Spring 春, Summer 夏, Autumn 秋 and Winter 冬) defines five color roles.
Use `page` for the background, `surface` for raised areas, `ink` for text and icons,
`accent` for active controls and `on` for content on the accent. The background and
surfaces form the season's “paper”. Derive grays from ink.

- Separate surfaces with a change in background color and a hairline. Avoid shadows.

- Appearance has four modes: System, Day, Night and Midnight (`ThemeMode`). Midnight is true black and
  turns cover colors off. Cover colors are otherwise always on. There is no separate pure-black or
  cover-colors setting.
- A theme or appearance switch repaints every surface, open sheets and the full player included.
- Use the accent for the current tab, the song playing here, active shuffle or repeat,
  a filled Favorite button and a focused field. Raise the background of selected rows.
  Show playback on another device in ink.
- Use ink for neutral primary actions like **Copy link** and **Pair**. For **Stop monthly
  support**, use Spring's rose for the text and icon with a faint rose background in every season.
- Use the same gray for secondary icons in a row. The inactive Favorite button uses ink beside
  the full player's title and a quieter gray in the mini player and playback bar.

## Shapes and parts

- Covers, cards and grouped rows, sheets and popovers, and pills each have their radius, from the
  tokens.
- Screens are built from the client's own parts (`ui/Design.kt` on Android). No raw Material widgets
  (`Button`, `FilterChip`, `OutlinedTextField`, `Divider`), no ripple press circle, no stock-looking
  button. On Android, no liquid-glass imitation. Measure before adding blur or a per-frame effect.
- Use the square **好** seal for Favorite. Show an outline for a song the listener can add
  and fill it in when the song is in Favorites.
- Use Literata for page titles and Inter for everything else.
- Fonts render the same in every toolkit: the same face and weight, with the blur where the design has
  one.

## The players and the chrome

- Navigation and the player are one outlined pill each, with the page blurred inside. Content scrolls
  under them.
- On wide screens, Back keeps its place before Home. Dim it on Home. Reserve the corner for the
  window controls, including when the sidebar is open. Inset the top pill only on that side. On the
  other side, line it up with the player pill.
- In the full player, line up the first tab's icon with the lyrics, device icons and queue covers.
  Keep Autoplay and AutoMix together on the left and Shuffle and Repeat on the right.
  On wide screens, the cover and seek bar share both edges, even on pause. Back stays at the
  left margin, below the window controls when they occupy that corner.
- When another device plays, keep the artist and album links in the wide player. The device button
  names the output.
- Use ink for playback controls and a muted shade for secondary labels and inactive controls.
- Draw the seek bar track at 22% ink, the played portion in ink and the playhead in the accent.
  Draw mix ranges below the track at 45% ink so the playhead leaves them visible. Keep the
  incoming range for that play of the song. A seek or skip starts a new play.
- Keep the local device first in Devices. When it plays, show a chevron on that row and open
  the output picker from it. When another device plays, the same row brings playback back.
  Mark the playing device without reordering the list. On desktop, open the menu over the
  rows below so the player and panel stay in place. See [Remote control](sync.md#remote-control).
- Open devices, lyrics and queue in a full-height sidebar on the right from 1000 px on the web
  and from 760 px on desktop. Use the page background and a hairline border. Align its tabs with
  the top pill. As the panel slides in, narrow the page and recenter the pills with the same
  easing. Collapse tab labels and volume first when a pill runs out of space. Last, fold the
  devices, lyrics and queue buttons into one that toggles the panel shown last. Keep Search
  reachable at every width. If its hint won’t fit, show the icon. Give the active field the
  full row beside Close in a narrow window. Closing it restores the surrounding controls.
- In narrower browser windows, open the panel as a sheet. Click outside it to dismiss.
  In a narrower desktop window, the panel covers the window under both pills, with its tabs
  below the top pill, and the page keeps its width. Going to another page closes it.
  Esc closes every layout.

- Use sheets for other panels. Open settings for an item in the sidebar in a centered dialog.
- Fit whole cards between the gutters on wide horizontally scrolling shelves.
- Keep the category rail visible on Settings subpages. When the sidebar leaves too little
  room for the rail, wrap the categories below the page title.
- Limit the width of track lists on large displays and scale covers with the window.

<a id="nothing-moves-under-you"></a>

## Keep controls in place

- Keep playback controls, the top bar, search and shuffle in place as panels open, data
  loads and long titles wrap. Reserve room for device-specific controls like a plugin's
  headphone button.
- Reserve a consistent row height for two-line names. For a song without an album, show
  **Single** and link it to the release.
- Open sheets and dialogs at their final size.
- When opening a page from a tile, show its title and cover immediately, even if the image
  is low resolution. When resuming the app, show the current state without replaying animations.

<a id="values-arrive-whole"></a>

## Loading states

- Wait for a final value before displaying a list count or a planned mix. A temporary zero
  can make a populated library look empty.
- Use `sketch` placeholders shaped like the missing items. Enable shimmer only with Motion
  set to Full and only after the core's quick-load threshold. Fade in the loaded content.
- For slow operations show a progress bar. Include the estimated time left for long jobs.

## Motion

- Give repeated actions the same motion. Keep background refreshes quiet. Update only what
  changed and keep the listener's place.
- Follow the gesture when someone dismisses a surface. Continue in that direction on release
  and return smoothly on cancellation. Let nearby content move into the freed space with it.
- On phones, open a detail page from the artwork tapped. From text, fade it in as it grows
  from slightly smaller to full size. Let a back drag take over mid-motion. At every depth it shrinks
  and rounds the page under the finger. Return it to the visible artwork or, for a text link
  or missing cover, fade the card over the stationary previous page. Mark artwork with
  `opensFrom` on Android or `opens` on iPhone.
- Show the result before closing a menu. When someone adds a favorite, let the button fill
  in before dismissing the menu.
- Use nori's Motion setting to decide when to skip animations.

## Sheets, dialogs and notices

- Keep the background blurred while a menu or dialog is open.
- Confirm destructive actions in a dialog. Explain the scope, for example “Remove from
  this device only”.
- For a single choice, such as a playlist name or jam invite setting, use a short dialog
  with a useful default. Let people drag profiles into a group directly.
- Put uncommon options under **Advanced**. For a setting with several fields like a proxy,
  open a dialog from its row. Use a subpage for longer tasks like arranging Home rows.
- Show one notice per event. Put actions on the relevant screen and keep notices button-free.
- If a row is crowded, simplify the layout or remove a rarely used action. Long press and
  **⋯** should open the same menu.

## Lists and items

- Place song rows directly on the page without separators. Reserve grouped plates for settings.
- Give an album, artist or song the same menu on its card, cover, header and list row.
- Show the profile picture in the corner of the cover. For remote items, use the cloud icon alone.
- Dim unavailable items so people can still find them.
- Use `itemMotion` to animate removals and reposition remaining rows after filtering.
  Use a single switch for a binary choice.
- Preserve the user's order. Only dragging a profile should change its position.
- Group catalogs by type. Keep installed items in a single list.
- Build Home from content the source provides. Give empty pages a next step, such as
  **Import playlist** on an empty Playlists page.
- Remove redundant information. Artist pages already identify the artist, so show the
  year on album cards. Omit links to the current page from song menus.

## Words

- Name the page in its title and use verbs for actions. Omit subtitles under page
  titles, including during setup.
- Use secondary text in Settings for a value, a state or a cost the label leaves out.
- Show the specific error the core reported. “The server refused the connection”
  gives someone a place to start. “Failed” doesn't.
- Mask passwords and other secrets.
- Match the album page's capitalization for audio formats.
- Translate enums in the client. Keep display strings out of the core. See [Translations](translations.md).

## Showing UI work

- Before redesigning a control, check how other music apps handle the same task.
  Remove unused alternatives after choosing the layout.
- Exercise the complete flow in a real build, including closing, reopening and going back.
  Run desktop and web checks headlessly on the Linux test machine.
- Show labeled before and after screenshots for each affected client, Android first.
  Capture enough of the page to show the change and include an MP4 for motion.
  If a client was unavailable, say which one and leave its screenshot out.
