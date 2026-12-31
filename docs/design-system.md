# AccordCode visual system
Desktop and Android follow the same base palette. Android may use the system
dynamic accent when readable and falls back to the shared accent.

| Token | Dark | Light |
|---|---|---|
| Background | #111315 | #F6F8FA |
| Surface | #191C20 | #FFFFFF |
| Raised | #22262B | #E7EBF0 |
| Text | #E4E8EC | #17212B |
| Secondary text | #A2AAB4 | #5D6874 |
| Accent | #9BCBFF | #265E90 |
| Success | #8BD5AC | appropriate accessible contrast |
| Error | #FFB4AB | appropriate accessible contrast |

Use system UI typography and monospace only for terminal/code. Use an 8-unit
spacing rhythm, rounded surfaces and minimal borders. Desktop is compact,
mouse/keyboard friendly and resizable. Android preserves 48dp interactive
targets, adaptive layouts, system insets, bottom navigation and nested
settings without duplicating platform chrome. Security confirmations remain
explicit, but status, downloading, installation and settings text are concise.
