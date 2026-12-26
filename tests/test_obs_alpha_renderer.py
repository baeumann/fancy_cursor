"""Regression tests for the full transparent OBS Browser Source renderer."""
from __future__ import annotations

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class OBSAlphaRendererTests(unittest.TestCase):
    def test_obs_source_uses_true_alpha_and_not_a_colour_key(self):
        html = (ROOT / "obs" / "browser_source" / "index.html").read_text(encoding="utf-8")
        script = (ROOT / "obs" / "browser_source" / "overlay-script.js").read_text(encoding="utf-8")
        self.assertIn("background:transparent", html.replace(" ", ""))
        self.assertIn("getContext('2d', { alpha: true", script)
        self.assertIn("ctx.clearRect(0, 0, canvas.width, canvas.height)", script)
        self.assertNotIn("chroma", script.lower())
        self.assertNotIn("#00ff00", script.lower())

    def test_obs_source_renders_the_complete_desktop_effect_stack(self):
        script = (ROOT / "obs" / "browser_source" / "overlay-script.js").read_text(encoding="utf-8")
        layers = (
            "drawRing", "drawHorizontal", "drawPixelMap", "drawVisualizer",
            "drawChat", "drawParticles", "drawToast", "drawEvents",
        )
        for layer in layers:
            with self.subTest(layer=layer):
                self.assertIn(f"function {layer}(", script)
                call_fragment = f"{layer}(state.events" if layer == "drawEvents" else f"{layer}(layers"
                self.assertIn(call_fragment, script)
        self.assertIn("state.overlay_layers", script)
        self.assertIn("/source/state", script)
        self.assertIn("gradient.addColorStop(.24", script)  # dense smoke core
        self.assertIn("gradient.addColorStop(.62", script)  # broad soft shoulder

    def test_desktop_opengl_overlay_requests_an_alpha_framebuffer(self):
        source = (ROOT / "gpu_renderer.py").read_text(encoding="utf-8")
        self.assertIn("alpha_size=8", source)
        self.assertIn("gl.glClearColor(0.0, 0.0, 0.0, 0.0)", source)
        # Tk fallback is explicitly colour-key transparency, not per-pixel alpha.
        app = (ROOT / "rubber_ring_web.pyw").read_text(encoding="utf-8")
        self.assertIn('self.root.attributes("-transparentcolor", BACKGROUND_KEY)', app)

    def test_live_source_payload_is_published_by_desktop_app(self):
        source = (ROOT / "rubber_ring_web.pyw").read_text(encoding="utf-8")
        self.assertIn('"ring": {', source)
        self.assertIn('"horizontal": {', source)
        self.assertIn('"pixel_map": {', source)
        self.assertIn('"visualizer": {', source)
        self.assertIn('"chat": {"bubbles": chat_bubbles}', source)
        self.assertIn('"particles": particles[:220]', source)
        self.assertIn("runtime.set_overlay_layers(layers)", source)


if __name__ == "__main__":
    unittest.main()
