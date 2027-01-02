# GPUI patches

Start with the [0.2.2 archive and keyboard backport](PROVENANCE.md). The initial
import (`5e88dd5`) already had local changes, including cross-window drag hooks.
The table covers subsequent non-merge changes to GPUI through `d1cc1a1`.

On upgrade, compare with the published archive first. Check **Upstream** candidates
against the new release and carry **Rexorz** behavior deliberately. **Mixed** commits
need separate decisions for each part. Verify upstream adoption before dropping a patch.

| Commit | Scope | Why we carry it |
| --- | --- | --- |
| `381cd5a` | Upstream | Expose native blur capability so the UI can avoid unsupported effects. |
| `743d8d9` | Upstream | Skip unchanged frames and cache rasterized paths on software renderers. Clip Blade quad geometry to outward-rounded masks. |
| `cecee6e` | Upstream | Distinguish keypad input and recognize Windows browser, media and volume keys. |
| `4eb70cf` | Mixed | Make fallback prompts keyboard accessible and wrap details. Rexorz selects Cancel first. |
| `50b03c5` | Upstream | Preserve Windows IME composition, commit ordering and Space input. |
| `873e0aa` | Rexorz | Show hoverable tooltips after 1 s and hide them after 100 ms. Ordinary tooltips keep their 500 ms delay. |
| `6421581` | Mixed | Expose physical key identity across layouts. Rexorz uses XKB names for terminal input on Linux and maps Windows scan codes to those names. |
| `8abafb2` | Mixed | Keep zoom consistent across painting, input and IME. Review the frame cap and KWin backdrop controls separately. |
| `ddd93a7` | Upstream | Defer file export until requested and distinguish Wayland file copies from internal moves. |
| `a991b54` | Upstream | Support X11 file export through XDND target discovery, negotiation and transfer. |
| `d623ec3` | Upstream | Allow a window to present a custom modal view for prompts such as paste confirmation. |
| `e6613c6` | Upstream | Restore the original focus target when one prompt replaces another. |
| `798c783` | Mixed | Cache monospace ASCII glyphs for Rexorz terminals. Independently guard delayed Wayland callbacks after teardown. |
| `f6b75f0` | Upstream | Use the standard ATOM property type so other X11 clients recognize drop targets. |
| `3a8d71a` | Upstream | Accept up to 64 KiB of UTF-8 text per Linux drop while preferring file URIs. |
| `364a370` | Upstream | Release the Wayland pointer drag while the recipient continues reading files. |
| `33f0bc5` | Mixed | Restore a live Wayland move after a late XWayland rejection. On X11, preserve local release coordinates outside all windows for pane tear-out. |

Inspect a change with `git show <commit> -- vendor/gpui`. Keep future fork changes
isolated and add their rationale here. Keep product policy in the client when the
platform API permits it.
