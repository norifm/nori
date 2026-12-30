Based on i-slint-renderer-skia 1.19.1 from crates.io. Upstream licenses are in LICENSES.

The build script watches its own source. Restoring identical files in a different directory
order then reuses the renderer and the generated desktop UI.

Changes marked NORI expose owned Skia image conversion, the wgpu 30 resource-cache budget,
and rendering offscreen layers through a shared OpenGL context. OpenGL context access supports
owned cover uploads and GPU mosaics. Custom presentation asks for the buffer's age and tells EGL what changed
only for frames drawn partly, as the desktop's are where the CPU draws; swap interval control lets the desktop
pace composited X11 frames without a second vblank wait. These avoid duplicate raster buffers and bound retained GPU
resources without borrowed Vulkan cover images.

A drawn text reads its text, font, wrap, overflow, alignment and markdown flag itself, so partial
rendering repaints it when they change even after the text layout cache replaced its entry (an item
measured in another wrap mode): without that, a retained layer kept an old title on screen.

Slint puts each text on whole pixels. Texts inside a text drawn in no ink take that text's place on them
instead of one each: the desktop draws a lyric line's words so, and they rise by parts of a pixel.

The renderer rounds repaint bounds out to whole screen pixels before it selects items to draw.
This includes items that cover only part of a pixel along the edge Skia clears.

A wgpu 30 renderer can be made retained, as the OpenGL layers are: drawing into a texture that still
holds its last frame repaints only what changed (`SkiaWGPU30Renderer::retained`,
`render_to_texture_kept`), so a seek bar step repaints the bar, not the whole player.

Retained wgpu renderers can draw with one Skia context (`context`), as the OpenGL layers do, for one glyph atlas
and one resource cache. `free_gpu_resources` and `OpenGLSurface::release_window` give back what a hidden window
does not need; `replace_window` makes its drawable again.

Fonts are opened by a font manager that knows no system fonts (`data_font_manager`): fontique has chosen the
file already, and a system one on Linux reads fontconfig's lists a second time.

A wgpu texture with no native one (wgpu could not make it, its memory full) is left out of a frame:
the crate's import panicked, which lost the frame.

Direct3D 12 wraps a texture in the state wgpu left it in (a render target to draw into, a pixel shader
resource to sample), not PRESENT: Skia's barriers from a state the texture wasn't in left wgpu's record
of it wrong.

The root manifest patches crates.io and excludes this copy from the workspace.
Two style lints allow the existing upstream rendering callback signatures.
