"""GPU-accelerated canvas adapter for Rubber Ring Follower.

The adapter intentionally implements the small subset of tkinter.Canvas used by
rubber_ring_web.pyw. Drawing objects are retained and updated in place, then
rendered in batches through pyglet/OpenGL. The Windows overlay is sized to the
full physical virtual desktop and uses Pyglet's 1:1 DPI mode so cursor and window
coordinates remain aligned across monitors with different scaling settings. A
transparent overlay window is created with Pyglet's overlay style; the main
application can fall back to the original Tk canvas if this backend is unavailable.

This module imports pyglet lazily so the Tk fallback remains usable even when
pyglet is not installed.
"""

from __future__ import annotations

from dataclasses import dataclass
import ctypes
from ctypes import wintypes
import math
import random
import time
from typing import Any, Callable, Iterable

try:                                    # soft smoke; without it the old fine dust is used
    from rubber_ring import smoke as _smoke
except Exception:                       # pragma: no cover - packaging problem, never fatal
    _smoke = None


@dataclass(slots=True)
class _DustParticle:
    shape: Any
    x: float
    y: float
    velocity_x: float
    velocity_y: float
    age: float
    lifetime: float
    initial_opacity: int
    radius: float
    puff: Any = None                    # rubber_ring.smoke.SmokePuff for smoke sprites, None for plain dust


@dataclass(slots=True)
class _CanvasItem:
    kind: str
    obj: Any
    x: float = 0.0
    y: float = 0.0
    x2: float = 0.0
    y2: float = 0.0
    anchor_x: str = "center"
    anchor_y: str = "center"
    font_size: float = 12.0
    text: str = ""


class PygletCanvas:
    """A tkinter.Canvas-compatible drawing surface backed by batched OpenGL."""

    def __init__(
        self,
        width: int,
        height: int,
        *,
        screen_left: int = 0,
        screen_top: int = 0,
        ui_scale: float = 1.0,
        caption: str = "Rubber Ring Follower GPU Overlay",
        on_close: Callable[[], None] | None = None,
    ) -> None:
        try:
            import pyglet
            # The overlay uses Windows virtual-screen and cursor coordinates in
            # physical pixels. Force Pyglet's 1:1 mode so a high-DPI primary
            # monitor cannot scale the window independently of those metrics.
            pyglet.options["dpi_scaling"] = "real"
            from pyglet import gl, shapes
            from pyglet.graphics import Batch
            from pyglet.sprite import Sprite
            from pyglet.text import Label
            from pyglet.window import Window
        except Exception as exc:  # pragma: no cover - depends on target machine
            raise RuntimeError(
                "The GPU renderer requires pyglet 2.1. Install it with "
                '`py -m pip install "pyglet>=2.1,<2.2"`.'
            ) from exc

        self._pyglet = pyglet
        self._gl = gl
        self._shapes = shapes
        self._label_type = Label
        self._sprite_class = Sprite
        self.width = int(width)
        self.height = int(height)
        self.ui_scale = max(0.75, min(2.0, float(ui_scale)))
        self.items: dict[int, _CanvasItem] = {}
        self._next_id = 1
        self._closed = False
        self._close_requested = False
        self._on_close_callback = on_close
        self._last_frame_error: str | None = None
        self._particles: list[_DustParticle] = []
        self._particle_rng = random.Random()
        self._last_particle_update = time.perf_counter()
        self._max_particles = 260
        self._smoke_images: list[Any] = []
        self._smoke_clock = 0.0

        # An alpha channel is required for a truly transparent desktop overlay.
        try:
            config = gl.Config(
                double_buffer=True,
                alpha_size=8,
                depth_size=0,
                stencil_size=0,
                sample_buffers=0,
            )
            overlay_style = Window.WINDOW_STYLE_OVERLAY
            self.window = Window(
                width=self.width,
                height=self.height,
                caption=caption,
                resizable=False,
                style=overlay_style,
                config=config,
                # Build the context and apply click-through/taskbar styles before
                # showing the overlay, avoiding a brief focus-stealing window.
                visible=False,
                vsync=False,
            )
        except Exception as exc:  # pragma: no cover - requires a desktop GPU
            raise RuntimeError(
                "Could not create a transparent OpenGL overlay window. "
                "The Tk renderer can be selected with RUBBER_RING_RENDERER=tk. "
                f"Details: {exc}"
            ) from exc

        try:
            # Reapply both size and position after creation. On mixed-DPI
            # multi-monitor desktops Pyglet/Windows can initially create a
            # correctly positioned but incorrectly sized surface if the
            # process DPI context was established too late by another module.
            self.window.set_size(self.width, self.height)
            self.window.set_location(int(screen_left), int(screen_top))
            self.window.switch_to()
            gl.glEnable(gl.GL_BLEND)
            gl.glBlendFunc(gl.GL_SRC_ALPHA, gl.GL_ONE_MINUS_SRC_ALPHA)
            gl.glClearColor(0.0, 0.0, 0.0, 0.0)

            # Shapes are drawn first, then dark text outlines, then foreground
            # text. This preserves the stacking used by the original Tk canvas.
            self._shape_batch = Batch()
            self._outline_batch = Batch()
            self._text_batch = Batch()
            self._particle_batch = Batch()
            self._smoke_images = self._build_smoke_images()
            self.renderer_info = self._read_renderer_info()
            self.renderer_info += f" | UI scale={self.ui_scale:.3f}x"
            self.hwnd = self._find_window_handle(caption)
            window_geometry = "window handle unavailable"
            if self.hwnd:
                window_geometry = self._apply_windows_overlay_styles(
                    self.hwnd,
                    screen_left,
                    screen_top,
                    self.width,
                    self.height,
                )
            try:
                logical_size = self.window.get_size()
                framebuffer_size = self.window.get_framebuffer_size()
                location = self.window.get_location()
            except Exception:
                logical_size = (self.width, self.height)
                framebuffer_size = (self.width, self.height)
                location = (screen_left, screen_top)
            self.renderer_info = (
                f"{self.renderer_info} | virtual window={location} "
                f"{logical_size[0]}x{logical_size[1]} | "
                f"framebuffer={framebuffer_size[0]}x{framebuffer_size[1]} | "
                f"{window_geometry} | DPI mode=real"
            )
            self._renderer_info_base = self.renderer_info.replace(
                f" | UI scale={self.ui_scale:.3f}x", "", 1
            )

            if on_close is not None:
                self.window.push_handlers(on_close=self._handle_window_close)
            self.window.set_visible()
        except Exception:
            try:
                self.window.close()
            except Exception:
                pass
            raise

    @staticmethod
    def _decode_gl_string(value: Any) -> str:
        if not value:
            return "unknown"
        try:
            return value.decode("utf-8", errors="replace")
        except AttributeError:
            return str(value)

    def _read_renderer_info(self) -> str:
        gl = self._gl
        vendor = self._decode_gl_string(gl.glGetString(gl.GL_VENDOR))
        renderer = self._decode_gl_string(gl.glGetString(gl.GL_RENDERER))
        version = self._decode_gl_string(gl.glGetString(gl.GL_VERSION))
        return f"OpenGL renderer: {renderer} | vendor: {vendor} | version: {version}"

    @staticmethod
    def _find_window_handle(caption: str) -> int | None:
        """Find the native Pyglet window by its unique caption on Windows."""
        if not hasattr(ctypes, "windll"):
            return None
        user32 = ctypes.windll.user32
        user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
        user32.FindWindowW.restype = wintypes.HWND
        hwnd = user32.FindWindowW(None, caption)
        return int(hwnd) if hwnd else None

    @staticmethod
    def _apply_windows_overlay_styles(
        hwnd: int,
        screen_left: int,
        screen_top: int,
        screen_width: int,
        screen_height: int,
    ) -> str:
        """Fit the click-through overlay to the full physical virtual desktop."""
        if not hasattr(ctypes, "windll"):
            return "non-Windows window styles not applied"
        user32 = ctypes.windll.user32
        get_long = getattr(user32, "GetWindowLongPtrW", user32.GetWindowLongW)
        set_long = getattr(user32, "SetWindowLongPtrW", user32.SetWindowLongW)
        get_long.argtypes = [wintypes.HWND, ctypes.c_int]
        get_long.restype = ctypes.c_ssize_t
        set_long.argtypes = [wintypes.HWND, ctypes.c_int, ctypes.c_ssize_t]
        set_long.restype = ctypes.c_ssize_t

        gwl_exstyle = -20
        ws_ex_transparent = 0x00000020
        ws_ex_toolwindow = 0x00000080
        ws_ex_appwindow = 0x00040000
        ws_ex_noactivate = 0x08000000
        style = int(get_long(hwnd, gwl_exstyle))
        style &= ~ws_ex_toolwindow
        style |= ws_ex_transparent | ws_ex_appwindow | ws_ex_noactivate
        set_long(hwnd, gwl_exstyle, style)

        set_pos = user32.SetWindowPos
        set_pos.argtypes = [
            wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int,
            ctypes.c_int, ctypes.c_int, wintypes.UINT,
        ]
        set_pos.restype = wintypes.BOOL
        hwnd_topmost = wintypes.HWND(-1)
        # Do not use SWP_NOSIZE here: explicitly size the top-level HWND to the
        # complete virtual-screen rectangle. This avoids clipping at the edge
        # of the primary monitor when a secondary display sits to its left.
        flags = 0x0010 | 0x0020 | 0x0040  # NOACTIVATE | FRAMECHANGED | SHOWWINDOW
        if not set_pos(
            hwnd,
            hwnd_topmost,
            int(screen_left),
            int(screen_top),
            int(screen_width),
            int(screen_height),
            flags,
        ):
            error_code = ctypes.get_last_error() if hasattr(ctypes, "get_last_error") else 0
            raise OSError(error_code, "SetWindowPos could not size the overlay to the virtual desktop")

        rect = wintypes.RECT()
        get_rect = user32.GetWindowRect
        get_rect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
        get_rect.restype = wintypes.BOOL
        if get_rect(hwnd, ctypes.byref(rect)):
            actual_width = int(rect.right - rect.left)
            actual_height = int(rect.bottom - rect.top)
            return (
                f"HWND bounds=({rect.left},{rect.top}) "
                f"{actual_width}x{actual_height}; expected="
                f"({screen_left},{screen_top}) {screen_width}x{screen_height}"
            )
        return "HWND bounds could not be queried"

    def _handle_window_close(self) -> None:
        self._close_requested = True
        if self._on_close_callback is not None:
            self._on_close_callback()

    @staticmethod
    def _rgba(value: Any, default: tuple[int, int, int, int] = (255, 255, 255, 255)) -> tuple[int, int, int, int]:
        if isinstance(value, tuple) and len(value) in (3, 4):
            parts = tuple(max(0, min(255, int(part))) for part in value)
            return parts + ((255,) if len(parts) == 3 else ())
        text = str(value or "").strip().lower()
        named = {
            "black": (0, 0, 0, 255),
            "white": (255, 255, 255, 255),
            "red": (255, 0, 0, 255),
            "green": (0, 128, 0, 255),
            "blue": (0, 0, 255, 255),
            "yellow": (255, 255, 0, 255),
            "gray": (128, 128, 128, 255),
            "grey": (128, 128, 128, 255),
            "transparent": (0, 0, 0, 0),
        }
        if text in named:
            return named[text]
        if text.startswith("#") and len(text) in (7, 9):
            try:
                values = tuple(int(text[index:index + 2], 16) for index in range(1, len(text), 2))
                return values + ((255,) if len(values) == 3 else ())
            except ValueError:
                return default
        return default

    @staticmethod
    def _parse_font(font: Any) -> tuple[str, float, bool]:
        if isinstance(font, (tuple, list)):
            family = str(font[0]) if font else "Arial"
            size = float(font[1]) if len(font) > 1 else 12.0
            styles = {str(item).lower() for item in font[2:]} if len(font) > 2 else set()
            return family, max(1.0, size), "bold" in styles
        return str(font or "Arial"), 12.0, False

    def set_ui_scale(self, value: float) -> None:
        """Update renderer scale metadata and resize particles already in flight."""
        new_scale = max(0.75, min(2.0, float(value)))
        old_scale = max(0.001, self.ui_scale)
        if abs(new_scale - old_scale) < 0.001:
            return
        ratio = new_scale / old_scale
        self.ui_scale = new_scale
        for particle in self._particles:
            particle.radius = max(0.5, particle.radius * ratio)
            if particle.puff is not None:
                puff = particle.puff
                puff.start_radius *= ratio
                puff.end_radius *= ratio
                puff.vx *= ratio
                puff.vy *= ratio
                puff.turbulence *= ratio
                puff.buoyancy *= ratio
                continue
            try:
                particle.shape.radius = particle.radius
            except Exception:
                pass
            particle.velocity_x *= ratio
            particle.velocity_y *= ratio
        base = getattr(self, "_renderer_info_base", self.renderer_info)
        self.renderer_info = f"{base} | UI scale={self.ui_scale:.3f}x"

    @property
    def has_active_particles(self) -> bool:
        """Whether transient GPU dust still needs frames to finish fading."""
        return bool(self._particles)

    def spawn_dust(
        self,
        points: Iterable[tuple[float, float]],
        color: Any = "#DCEBFF",
        *,
        count: int = 28,
        spread: float = 5.0,
        speed: tuple[float, float] = (16.0, 58.0),
        lifetime: tuple[float, float] = (0.32, 0.72),
    ) -> int:
        """Emit a short, fine-particle burst around supplied canvas positions.

        Particles are only available on the Pyglet/OpenGL canvas. The Tk canvas
        deliberately has no equivalent, so the visual effect is GPU-only.
        Coordinates use the same top-left origin as the Tk-compatible API.
        """
        if self._closed:
            return 0
        anchors = [(float(x), float(y)) for x, y in points]
        if not anchors:
            return 0
        count = max(0, min(int(count), 72))
        if count == 0:
            return 0

        rgb = self._rgba(color)[:3]
        rng = self._particle_rng
        if self._smoke_images and _smoke is not None:
            return self._spawn_smoke(anchors, rgb, count, spread)
        created = 0
        for _ in range(count):
            anchor_x, anchor_y = rng.choice(anchors)
            angle = rng.uniform(0.0, math.tau)
            jitter = rng.uniform(0.5, max(0.5, float(spread))) * self.ui_scale
            x = anchor_x + math.cos(angle) * jitter
            y = anchor_y + math.sin(angle) * jitter
            particle_angle = angle + rng.uniform(-0.65, 0.65)
            velocity = rng.uniform(float(speed[0]), float(speed[1])) * self.ui_scale
            lifetime_seconds = rng.uniform(float(lifetime[0]), float(lifetime[1]))
            opacity = rng.randint(115, 205)
            radius = rng.uniform(0.7, 1.65) * self.ui_scale

            shape = self._shapes.Circle(
                x,
                self.height - y,
                radius=radius,
                color=rgb,
                batch=self._particle_batch,
            )
            shape.opacity = opacity
            self._particles.append(
                _DustParticle(
                    shape=shape,
                    x=x,
                    y=y,
                    velocity_x=math.cos(particle_angle) * velocity,
                    # A slight upward drift gives the particles a dusty, airy feel.
                    velocity_y=math.sin(particle_angle) * velocity - rng.uniform(5.0, 18.0),
                    age=0.0,
                    lifetime=lifetime_seconds,
                    initial_opacity=opacity,
                    radius=radius,
                )
            )
            created += 1

        overflow = len(self._particles) - self._max_particles
        if overflow > 0:
            expired = self._particles[:overflow]
            self._particles = self._particles[overflow:]
            for particle in expired:
                try:
                    particle.shape.delete()
                except Exception:
                    pass
        return created

    def _build_smoke_images(self) -> list[Any]:
        """Upload cached high-resolution puff textures with linear/mipmap filtering.

        Any texture or OpenGL setup failure falls back to the existing fine dust effect.
        """
        if _smoke is None:
            return []
        try:
            from pyglet.image import ImageData
            size = _smoke.TEXTURE_SIZE
            textures = []
            for variant in range(_smoke.TEXTURE_VARIANTS):
                image = ImageData(size, size, "RGBA", _smoke.build_puff_texture(1000 + variant, size), pitch=size * 4)
                try:                      # mipmaps keep scaled puffs smooth at every size
                    texture = image.get_mipmapped_texture()
                    min_filter = gl.GL_LINEAR_MIPMAP_LINEAR
                except Exception:
                    texture = image.get_texture()
                    min_filter = gl.GL_LINEAR
                # Be explicit: smoke is enlarged, rotated and reduced as it billows.
                # Linear sampling avoids the square texel edges that look pixel-art-like.
                texture.bind()
                gl.glTexParameteri(texture.target, gl.GL_TEXTURE_MIN_FILTER, min_filter)
                gl.glTexParameteri(texture.target, gl.GL_TEXTURE_MAG_FILTER, gl.GL_LINEAR)
                gl.glTexParameteri(texture.target, gl.GL_TEXTURE_WRAP_S, gl.GL_CLAMP_TO_EDGE)
                gl.glTexParameteri(texture.target, gl.GL_TEXTURE_WRAP_T, gl.GL_CLAMP_TO_EDGE)
                texture.anchor_x = size // 2
                texture.anchor_y = size // 2
                textures.append(texture)
            return textures
        except Exception as error:
            self._last_frame_error = f"smoke textures unavailable ({error}); using plain dust"
            return []

    def _spawn_smoke(self, anchors: list[tuple[float, float]], rgb: tuple[int, ...], count: int, spread: float) -> int:
        """A dense, short-lived smoke burst with billows at every source point."""
        # A burst needs overlapping volume, not a handful of individually visible
        # sprites. Keep it bounded by the renderer's global particle cap.
        # Effects often provide one anchor per glyph/pixel. Guarantee enough
        # overlapping billows per anchor, not merely a fixed total burst size.
        requested = max(float(count) * 4.0, float(len(anchors)) * 10.0)
        puff_count = max(36, min(220, int(round(requested))))
        puffs = _smoke.spawn_puffs(self._particle_rng, anchors, tuple(int(c) for c in rgb[:3]), puff_count, float(spread), self.ui_scale)
        created = 0
        for puff in puffs:
            try:
                sprite = self._sprite_class(self._smoke_images[puff.variant], x=puff.x, y=self.height - puff.y, batch=self._particle_batch)
            except Exception:
                break
            sprite.opacity = 0                              # waits invisibly until its release time
            sprite.color = puff.tint
            sprite.scale = puff.radius / (_smoke.TEXTURE_SIZE / 2)
            self._particles.append(_DustParticle(
                shape=sprite, x=puff.x, y=puff.y, velocity_x=puff.vx, velocity_y=puff.vy, age=puff.age,
                lifetime=puff.lifetime, initial_opacity=int(puff.peak_alpha), radius=puff.radius, puff=puff,
            ))
            created += 1
        overflow = len(self._particles) - self._max_particles
        if overflow > 0:
            expired, self._particles = self._particles[:overflow], self._particles[overflow:]
            for particle in expired:
                try:
                    particle.shape.delete()
                except Exception:
                    pass
        return created

    def _advance_smoke(self, particle: _DustParticle, dt: float) -> bool:
        puff = particle.puff
        if not _smoke.step_puff(puff, dt, self._smoke_clock):
            try:
                particle.shape.delete()
            except Exception:
                pass
            return False
        sprite = particle.shape
        particle.x, particle.y, particle.radius = puff.x, puff.y, puff.radius
        sprite.update(x=puff.x, y=self.height - puff.y, rotation=puff.rotation, scale=puff.radius / (_smoke.TEXTURE_SIZE / 2))
        sprite.color = puff.tint
        sprite.opacity = max(0, min(255, int(puff.alpha)))
        return True

    def _advance_dust(self) -> None:
        """Advance and fade GPU particles using elapsed time, not frame count."""
        now = time.perf_counter()
        dt = max(0.0, min(0.05, now - self._last_particle_update))
        self._last_particle_update = now
        if not self._particles or dt <= 0.0:
            return

        self._smoke_clock += dt
        alive: list[_DustParticle] = []
        for particle in self._particles:
            if particle.puff is not None:
                if self._advance_smoke(particle, dt):
                    alive.append(particle)
                continue
            particle.age += dt
            progress = particle.age / max(0.001, particle.lifetime)
            if progress >= 1.0:
                try:
                    particle.shape.delete()
                except Exception:
                    pass
                continue

            # Light drag and buoyancy keep the motion delicate rather than explosive.
            drag = max(0.0, 1.0 - 1.25 * dt)
            particle.velocity_x *= drag
            particle.velocity_y = particle.velocity_y * drag - 5.5 * dt
            particle.x += particle.velocity_x * dt
            particle.y += particle.velocity_y * dt
            particle.shape.x = particle.x
            particle.shape.y = self.height - particle.y
            fade = (1.0 - progress) ** 1.55
            particle.shape.opacity = max(0, min(255, int(particle.initial_opacity * fade)))
            alive.append(particle)
        self._particles = alive

    def pack(self, *_args: Any, **_kwargs: Any) -> None:
        """Compatibility no-op: a Pyglet window is already a top-level surface."""

    def create_text(self, x: float, y: float, **options: Any) -> int:
        text = str(options.get("text", ""))
        fill = self._rgba(options.get("fill", "#FFFFFF"))
        family, font_size, bold = self._parse_font(options.get("font"))
        anchor = str(options.get("anchor", "center")).lower()
        anchor_x = "left" if anchor.endswith("w") else "right" if anchor.endswith("e") else "center"
        anchor_y = "top" if anchor.startswith("n") else "bottom" if anchor.startswith("s") else "center"
        if anchor == "w":
            anchor_x, anchor_y = "left", "center"
        elif anchor == "e":
            anchor_x, anchor_y = "right", "center"

        text_width = options.get("width")
        kwargs: dict[str, Any] = {
            "text": text,
            "x": float(x),
            "y": float(self.height - float(y)),
            "font_name": family,
            "font_size": font_size,
            # Pyglet 2.1 replaced the old ``bold`` constructor argument
            # with ``weight``. The project pins Pyglet 2.1.19, so use the
            # current API rather than passing Tk-style font attributes.
            "weight": "bold" if bold else "normal",
            "color": fill,
            "anchor_x": anchor_x,
            "anchor_y": anchor_y,
            "batch": self._outline_batch if fill[:3] == (0, 0, 0) else self._text_batch,
        }
        if text_width is not None:
            kwargs["width"] = max(1, int(text_width))
            kwargs["multiline"] = True
        label = self._label_type(**kwargs)
        if str(options.get("state", "normal")).lower() in {"hidden", "disabled"}:
            label.visible = False
        item_id = self._next_id
        self._next_id += 1
        self.items[item_id] = _CanvasItem(
            kind="text", obj=label, x=float(x), y=float(y),
            anchor_x=anchor_x, anchor_y=anchor_y, font_size=font_size, text=text,
        )
        return item_id

    def create_rectangle(self, x1: float, y1: float, x2: float, y2: float, **options: Any) -> int:
        fill = self._rgba(options.get("fill", "#FFFFFF"))
        outline_value = options.get("outline", "")
        outline = self._rgba(outline_value, (0, 0, 0, 0)) if outline_value else (0, 0, 0, 0)
        border_width = max(0.0, float(options.get("width", 0) or 0))
        left = float(x1)
        top = float(y1)
        right = float(x2)
        bottom = float(y2)
        gl_y = self.height - bottom
        shape_kwargs = {
            "x": left,
            "y": gl_y,
            "width": max(0.0, right - left),
            "height": max(0.0, bottom - top),
            "color": fill,
            "batch": self._shape_batch,
        }
        if outline_value and border_width > 0:
            shape = self._shapes.BorderedRectangle(
                **shape_kwargs,
                border=border_width,
                border_color=outline,
            )
        else:
            shape = self._shapes.Rectangle(**shape_kwargs)
        item_id = self._next_id
        self._next_id += 1
        self.items[item_id] = _CanvasItem(
            kind="rectangle", obj=shape,
            x=left, y=top, x2=right, y2=bottom,
        )
        if str(options.get("state", "normal")) == "hidden":
            shape.visible = False
        return item_id

    def coords(self, item_id: int, *coordinates: float) -> tuple[float, ...] | None:
        item = self.items.get(int(item_id))
        if item is None:
            return None
        if item.kind == "text":
            if len(coordinates) >= 2:
                item.x = float(coordinates[0])
                item.y = float(coordinates[1])
                item.obj.x = item.x
                item.obj.y = self.height - item.y
            return (item.x, item.y)
        if len(coordinates) >= 4:
            x1, y1, x2, y2 = map(float, coordinates[:4])
            item.x, item.y, item.x2, item.y2 = x1, y1, x2, y2
            item.obj.x = x1
            item.obj.y = self.height - y2
            item.obj.width = max(0.0, x2 - x1)
            item.obj.height = max(0.0, y2 - y1)
        return (item.x, item.y, item.x2, item.y2)

    def itemconfigure(self, item_id: int, **options: Any) -> None:
        item = self.items.get(int(item_id))
        if item is None:
            return
        obj = item.obj
        if "state" in options:
            obj.visible = str(options["state"]).lower() not in {"hidden", "disabled"}
        if "fill" in options:
            color = self._rgba(options["fill"])
            obj.color = color
        if "outline" in options and hasattr(obj, "border_color"):
            obj.border_color = self._rgba(options["outline"], (0, 0, 0, 0))

    def delete(self, item_id: int) -> None:
        item = self.items.pop(int(item_id), None)
        if item is None:
            return
        try:
            item.obj.delete()
        except Exception:
            pass

    def tag_raise(self, _item_id: int) -> None:
        # Batch layering is deterministic: shapes -> outline labels -> text labels.
        # Foreground glyph labels therefore always render above the ring outline.
        return

    def bbox(self, item_id: int) -> tuple[float, float, float, float] | None:
        item = self.items.get(int(item_id))
        if item is None or item.kind != "text":
            return None
        obj = item.obj
        width = float(getattr(obj, "content_width", 0) or max(1.0, len(item.text) * item.font_size * 0.62))
        height = float(getattr(obj, "content_height", 0) or item.font_size * 1.35)
        if item.anchor_x == "left":
            left = item.x
        elif item.anchor_x == "right":
            left = item.x - width
        else:
            left = item.x - width / 2.0
        if item.anchor_y == "top":
            top = item.y
        elif item.anchor_y == "bottom":
            top = item.y - height
        else:
            top = item.y - height / 2.0
        return (left, top, left + width, top + height)

    def update_idletasks(self) -> None:
        """Pump the Pyglet window and draw the retained batches once."""
        if self._closed:
            return
        try:
            self.window.dispatch_events()
            if self._close_requested or self._closed:
                return
            self.window.switch_to()
            gl = self._gl
            framebuffer_width = self.width
            framebuffer_height = self.height
            get_framebuffer_size = getattr(self.window, "get_framebuffer_size", None)
            if callable(get_framebuffer_size):
                framebuffer_width, framebuffer_height = get_framebuffer_size()
            gl.glViewport(0, 0, int(framebuffer_width), int(framebuffer_height))
            gl.glClearColor(0.0, 0.0, 0.0, 0.0)
            gl.glClear(gl.GL_COLOR_BUFFER_BIT)
            gl.glEnable(gl.GL_BLEND)
            gl.glBlendFunc(gl.GL_SRC_ALPHA, gl.GL_ONE_MINUS_SRC_ALPHA)
            self._advance_dust()
            self._shape_batch.draw()
            self._outline_batch.draw()
            self._text_batch.draw()
            self._particle_batch.draw()
            self.window.flip()
            self._last_frame_error = None
        except Exception as exc:
            self._last_frame_error = str(exc)
            raise RuntimeError(f"OpenGL overlay rendering failed: {exc}") from exc

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        try:
            self.window.close()
        except Exception:
            pass
        self.items.clear()
        for particle in self._particles:
            try:
                particle.shape.delete()
            except Exception:
                pass
        self._particles.clear()
