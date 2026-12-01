# OdHive logo

| File | Use |
|---|---|
| `odhive-wordmark.svg` | Wordmark on light backgrounds |
| `odhive-wordmark-dark.svg` | Wordmark on dark backgrounds |
| `odhive-mark.svg` | Mark only, on light backgrounds |
| `odhive-mark-dark.svg` | Mark only, on dark backgrounds |
| `odhive-icon.svg` | Mark on an ink hexagon: favicon, app and tray icon (`crates/odhive-desktop/icons/icon.png` is its 512 px render) |

The "O" is a hexagon (a hive cell) split into three segments, one per running
server, with a status light in the middle. The dot on the "i" is a small cell.

Colors: ink `#171717` (white `#FFFFFF` on dark backgrounds) with a honey amber
`#F5A524` status light and i-dot. Amber is the only colour; keep it small.

Lettering is converted to outlines from the Outfit typeface (SIL Open Font License 1.1).

Render the app icon with `rsvg-convert -w 512 -h 512 odhive-icon.svg -o ../../crates/odhive-desktop/icons/icon.png`.
