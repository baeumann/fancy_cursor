"""GPU-accelerated canvas adapter for Rubber Ring Follower.

The adapter intentionally implements the small subset of tkinter.Canvas used by
rubber_ring_web.pyw. Drawing objects are retained and updated in place, then
rendered in batches through pyglet/OpenGL.  A transparent overlay window is
created with pyglet's overlay window style; the main application can fall back
to the original Tk canvas if this backend is unavailable.

This module imports pyglet lazily so the Tk fallback remains usable even when
pyglet is not installed.
"""

from __future__ import annotations

from dataclasses import dataclass
import ctypes
from ctypes import wintypes
import math
from typing import Any, Callable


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
        caption: str = "Rubber Ring Follower GPU Overlay",
        on_close: Callable[[], None] | None = None,
    ) -> None:
        try:
            import pyglet
            from pyglet import gl, shapes
            from pyglet.graphics import Batch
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
        self.width = int(width)
        self.height = int(height)
        self.items: dict[int, _CanvasItem] = {}
        self._next_id = 1
        self._closed = False
        self._close_requested = False
        self._on_close_callback = on_close
        self._last_frame_error: str | None = None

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
            self.renderer_info = self._read_renderer_info()
            self.hwnd = self._find_window_handle(caption)
            if self.hwnd:
                self._apply_windows_overlay_styles(self.hwnd, screen_left, screen_top)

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
    ) -> None:
        """Keep the transparent overlay topmost, click-through and in the taskbar."""
        if not hasattr(ctypes, "windll"):
            return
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
        flags = 0x0001 | 0x0010 | 0x0020  # NOSIZE | NOACTIVATE | FRAMECHANGED
        set_pos(hwnd, hwnd_topmost, int(screen_left), int(screen_top), 0, 0, flags)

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
            "bold": bold,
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
            self._shape_batch.draw()
            self._outline_batch.draw()
            self._text_batch.draw()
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
