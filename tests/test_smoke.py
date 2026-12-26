"""The smoke effect: textures, flow field, puff life cycle, and (when a display exists) the real GL canvas."""
from __future__ import annotations

import math
import os
import random
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from rubber_ring import smoke  # noqa: E402

PHASE = (0.3, 1.1, 2.0, 0.7)


class TextureTests(unittest.TestCase):
    def test_smoke_texture_has_enough_resolution_for_large_scaled_puffs(self):
        self.assertGreaterEqual(smoke.TEXTURE_SIZE, 256)
        self.assertGreaterEqual(smoke.TEXTURE_VARIANTS, 6)

    def test_smoke_alpha_is_not_reduced_to_coarse_pixel_steps(self):
        data = smoke.build_puff_texture(2048)
        alpha_values = {data[index + 3] for index in range(0, len(data), 4)}
        # Smooth noise and feathered edges should produce a broad range of alpha values.
        self.assertGreater(len(alpha_values), 100)

    def test_a_puff_is_soft_opaque_in_the_middle_and_empty_at_the_edge(self):
        size = smoke.TEXTURE_SIZE
        data = smoke.build_puff_texture(1001)               # one of the textures the renderer uses
        self.assertEqual(len(data), size * size * 4)
        alpha = lambda x, y: data[(y * size + x) * 4 + 3]
        middle = [alpha(x, y) for x in range(size // 4, 3 * size // 4) for y in range(size // 4, 3 * size // 4)]
        self.assertGreater(max(middle), 120)
        self.assertGreater(min(middle), 10)                     # translucent but never a hole
        for x, y in ((0, size // 2), (size - 1, size // 2), (size // 2, 0), (size // 2, size - 1), (0, 0), (size - 1, size - 1)):
            self.assertEqual(alpha(x, y), 0)
        # the fade towards the rim is gradual, not a hard disc
        ring = [alpha(size // 2 + step, size // 2) for step in range(0, size // 2)]
        self.assertGreater(len({value // 16 for value in ring}), 6)


    def test_puff_edge_has_irregular_cloud_silhouette(self):
        size = smoke.TEXTURE_SIZE
        data = smoke.build_puff_texture(2048)
        samples = []
        for index in range(16):
            angle = index * math.tau / 16
            x = int(size / 2 + math.cos(angle) * 0.60 * size / 2)
            y = int(size / 2 + math.sin(angle) * 0.60 * size / 2)
            samples.append(data[(y * size + x) * 4 + 3])
        self.assertGreater(max(samples) - min(samples), 35)

    def test_textures_are_repeatable_and_differ_between_seeds(self):
        self.assertEqual(smoke.build_puff_texture(3), smoke.build_puff_texture(3))
        self.assertNotEqual(smoke.build_puff_texture(3), smoke.build_puff_texture(4))

    def test_puffs_are_near_white_so_that_they_can_be_tinted(self):
        data = smoke.build_puff_texture(1)
        levels = [data[i] for i in range(0, len(data), 4) if data[i + 3] > 40]
        self.assertGreater(min(levels), 150)


class FlowTests(unittest.TestCase):
    def test_flow_is_bounded_and_swirls_without_sources_or_sinks(self):
        step = 0.5
        for x, y, t in ((10, 20, 0.3), (200, 100, 1.0), (-50, 70, 2.0), (333, -41, 5.5)):
            u1, _ = smoke.smoke_flow(x + step, y, t, PHASE)
            u0, _ = smoke.smoke_flow(x - step, y, t, PHASE)
            _, v1 = smoke.smoke_flow(x, y + step, t, PHASE)
            _, v0 = smoke.smoke_flow(x, y - step, t, PHASE)
            self.assertLess(abs((u1 - u0) / (2 * step) + (v1 - v0) / (2 * step)), 0.01)
        for x in range(0, 400, 37):
            for y in range(0, 400, 41):
                u, v = smoke.smoke_flow(x, y, 0.7, PHASE)
                self.assertLessEqual(max(abs(u), abs(v)), 1.01)


class PuffTests(unittest.TestCase):
    def burst(self, count=30, scale=1.0):
        return smoke.spawn_puffs(random.Random(5), [(100.0, 100.0), (300.0, 100.0)], (0, 255, 170), count, 8.0, scale)

    def test_a_burst_releases_dense_billows_almost_together_with_a_few_wisps(self):
        puffs = self.burst()
        self.assertEqual(len(puffs), 30)
        self.assertTrue(all(puff.age <= 0 for puff in puffs))
        self.assertLessEqual(max(-puff.age for puff in puffs), 0.09)
        radii = sorted(puff.start_radius for puff in puffs)
        self.assertGreater(radii[-1], 1.6 * radii[0])
        self.assertGreater(min(puff.peak_alpha for puff in puffs), 145)
        self.assertGreater(sum(puff.start_radius for puff in puffs) / len(puffs), 10)
        self.assertLess(max(puff.lifetime for puff in puffs), 1.4)
        self.assertTrue(all(0 <= puff.variant < smoke.TEXTURE_VARIANTS for puff in puffs))

    def test_sizes_follow_the_ui_scale(self):
        small = max(puff.end_radius for puff in self.burst(scale=1.0))
        large = max(puff.end_radius for puff in self.burst(scale=2.0))
        self.assertAlmostEqual(large / small, 2.0, places=5)

    def test_a_puff_waits_then_fades_in_billows_rises_cools_and_dissolves(self):
        puff = self.burst(1)[0]
        puff.age = -0.2
        clock, dt = 0.0, 1 / 60
        self.assertTrue(smoke.step_puff(puff, dt, clock))
        self.assertEqual(puff.alpha, 0.0)                       # still waiting for its release
        start_y, radii, alphas, tints = puff.y, [], [], []
        alive = True
        while alive:
            clock += dt
            alive = smoke.step_puff(puff, dt, clock)
            if alive and puff.age > 0:
                radii.append(puff.radius); alphas.append(puff.alpha); tints.append(sum(puff.tint))
        self.assertGreater(len(radii), 30)
        self.assertEqual(radii, sorted(radii))                  # only ever grows
        self.assertLess(puff.y, start_y)                        # canvas y points down: smoke went up
        peak = alphas.index(max(alphas))
        self.assertTrue(0 < peak < len(alphas) - 1)             # fades in, then out
        self.assertLess(alphas[0], max(alphas) * 0.5)
        self.assertLess(alphas[-1], max(alphas) * 0.3)
        self.assertGreater(max(alphas), 155)                  # clearly visible burst core
        self.assertLess(tints[-1], tints[0])                    # cools to a deeper tone

    def test_the_same_seed_gives_the_same_plume(self):
        run = lambda: [(round(p.x, 6), round(p.rotation, 6)) for p in self.burst(10)]
        self.assertEqual(run(), run())


@unittest.skipUnless(os.environ.get("DISPLAY") or os.name == "nt", "needs a display (run under xvfb-run)")
class GpuCanvasTests(unittest.TestCase):
    def setUp(self):
        try:
            import gpu_renderer
            self.canvas = gpu_renderer.PygletCanvas(400, 200)
        except Exception as error:                      # no OpenGL on this machine
            self.skipTest(f"no OpenGL canvas: {error}")

    def tearDown(self):
        self.canvas.close()

    def test_a_burst_creates_smoke_sprites_that_all_dissolve(self):
        self.assertTrue(self.canvas._smoke_images)
        created = self.canvas.spawn_dust([(100, 100), (300, 100)], "#00FFAA", count=28, spread=8.0)
        self.assertGreater(created, 20)
        self.assertTrue(self.canvas.has_active_particles)
        import time
        deadline = time.monotonic() + 8
        while self.canvas.has_active_particles and time.monotonic() < deadline:
            self.canvas.update_idletasks()
            time.sleep(0.01)
        self.assertFalse(self.canvas.has_active_particles)

    def test_without_textures_the_old_dust_is_used(self):
        self.canvas._smoke_images = []
        self.assertGreater(self.canvas.spawn_dust([(100, 100)], "#FFFFFF", count=10), 0)
        self.assertTrue(all(particle.puff is None for particle in self.canvas._particles))

    def test_the_cap_on_particles_holds(self):
        for _ in range(10):
            self.canvas.spawn_dust([(100, 100)], "#FFFFFF", count=72)
        self.assertLessEqual(len(self.canvas._particles), self.canvas._max_particles)


if __name__ == "__main__":
    unittest.main()
