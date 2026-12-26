"""High-resolution, soft drifting smoke for the GPU overlay.

Texture generation is pure Python so the effect remains optional and testable without
OpenGL. The renderer uploads a small set of cached, mipmapped RGBA puff textures and
moves one sprite per puff.

The texture uses domain-warped, smoothly interpolated noise and an irregular density
boundary. Most sprites form large overlapping billows; a few fast wisps break up the
silhouette. Mipmaps and linear filtering keep the dense burst smooth while it expands
and dissolves in roughly one second.
"""
from __future__ import annotations

from functools import lru_cache
import math
import random
from dataclasses import dataclass, field

# Puffs can grow to well over 100 screen pixels on scaled displays. 256px textures
# preserve fine detail, while twelve variants keep a burst from repeating one silhouette
# (about 3 MB of RGBA texture data per renderer).
TEXTURE_SIZE = 256
TEXTURE_VARIANTS = 12
_COOL = (70, 80, 96)  # smoke cools towards a muted blue-grey over its lifetime
_NOISE_LEVELS = (3, 5, 9, 17, 31, 57)


def _clamp(value: float, low: float = 0.0, high: float = 1.0) -> float:
    return low if value < low else high if value > high else value


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    if edge1 <= edge0:
        return 1.0 if x >= edge1 else 0.0
    t = _clamp((x - edge0) / (edge1 - edge0))
    return t * t * (3.0 - 2.0 * t)


def _fade(value: float) -> float:
    """Quintic interpolation has zero first and second derivatives at lattice points."""
    return value * value * value * (value * (value * 6.0 - 15.0) + 10.0)


# -- textures ------------------------------------------------------------------

@lru_cache(maxsize=TEXTURE_VARIANTS + 8)
def build_puff_texture(seed: int, size: int = TEXTURE_SIZE) -> bytes:
    """Build a deterministic, high-resolution RGBA smoke puff texture.

    RGB stays near white so the GPU sprite can tint it per puff. Alpha is deliberately
    translucent and feathered; it never relies on a hard-edged circular silhouette.
    """
    size = max(32, int(size))
    rng = random.Random(int(seed))
    lattices = {
        cells: [[rng.random() for _ in range(cells + 2)] for _ in range(cells + 2)]
        for cells in _NOISE_LEVELS
    }

    def noise(u: float, v: float, cells: int) -> float:
        # The coordinates are clamped, not wrapped. The final radial mask is zero at the
        # outside edge, so no tiled boundary can become visible in the sprite.
        gx = _clamp(u, 0.0, 0.999999) * cells
        gy = _clamp(v, 0.0, 0.999999) * cells
        ix, iy = int(gx), int(gy)
        fx, fy = _fade(gx - ix), _fade(gy - iy)
        lattice = lattices[cells]
        top = lattice[iy][ix] + (lattice[iy][ix + 1] - lattice[iy][ix]) * fx
        bottom = lattice[iy + 1][ix] + (lattice[iy + 1][ix + 1] - lattice[iy + 1][ix]) * fx
        return top + (bottom - top) * fy

    data = bytearray(size * size * 4)
    for j in range(size):
        v = (j + 0.5) / size
        y = v * 2.0 - 1.0
        for i in range(size):
            u = (i + 0.5) / size
            x = u * 2.0 - 1.0
            radius = math.hypot(x * 0.96, y * 1.04)
            offset = (j * size + i) * 4
            if radius >= 1.0:
                # Transparent pixels keep the same light RGB to avoid dark fringes with
                # straight-alpha blending during rotation and linear texture filtering.
                data[offset:offset + 4] = b"\xff\xff\xff\x00"
                continue

            # Two low-frequency warp fields bend the cloud into irregular billows.
            warp_x = u + 0.27 * (noise(v + 0.17, u + 0.31, 3) - 0.5)
            warp_x += 0.095 * (noise(u + 0.4, v + 0.8, 9) - 0.5)
            warp_y = v + 0.27 * (noise(u + 0.63, v + 0.11, 3) - 0.5)
            warp_y += 0.095 * (noise(v + 0.2, u + 0.6, 9) - 0.5)

            broad = noise(warp_x, warp_y, 3)
            medium = noise(warp_x, warp_y, 5)
            billow = noise(warp_x, warp_y, 9)
            folds = noise(warp_x + 0.13, warp_y - 0.21, 17)
            fine = noise(warp_x - 0.19, warp_y + 0.07, 31)
            wisps = noise(warp_x + 0.27, warp_y + 0.43, 57)

            # Mostly broad volume, with restrained high-frequency detail. The earlier
            # texture gave fine noise too much weight, creating visible block-like cells.
            density = (
                0.37 * broad
                + 0.27 * medium
                + 0.19 * billow
                + 0.10 * folds
                + 0.05 * fine
                + 0.02 * wisps
            )
            # Shift the density curve down so the interior forms a continuous cloud
            # instead of a collection of faint translucent wisps. The noise still
            # creates soft billows, but more of each puff contributes visible volume.
            density = smoothstep(0.12, 0.68, density)

            # A subtly uneven silhouette makes neighbouring puffs blend like smoke
            # instead of reading as identical round sprites. Keep a broad dense core,
            # then feather the outer edge across a generous distance.
            edge_noise = 0.43 * broad + 0.27 * medium + 0.19 * billow + 0.11 * folds
            # The wider boundary range gives each puff a cloud-like, multi-lobed
            # silhouette instead of a circular airbrush dot. The maximum remains
            # below the texture edge so alpha is fully zero at the outermost texels.
            boundary = 0.64 + 0.26 * edge_noise
            normalized_radius = radius / max(0.1, boundary)
            falloff = 1.0 - smoothstep(0.48, 1.08, normalized_radius)
            alpha = _clamp((falloff ** 1.0) * (0.22 + 0.68 * density))

            # Gentle directional shading adds volume without a harsh bright/dark split.
            light = _clamp(0.52 - 0.20 * x - 0.24 * y)
            shade = 0.78 + 0.22 * (0.58 * light + 0.42 * density)
            level = int(255 * _clamp(shade))
            alpha_byte = int(255 * alpha)
            data[offset:offset + 4] = bytes((level, level, level, alpha_byte))

    return bytes(data)


# -- the flow field ----------------------------------------------------------------

def smoke_flow(x: float, y: float, t: float, phase: tuple[float, float, float, float]) -> tuple[float, float]:
    """Velocity of a divergence-free swirling flow (the curl of a stream function)."""
    p1, p2, p3, p4 = phase
    k1, k2 = 0.045, 0.11
    a1, b1 = k1 * x + 0.9 * t + p1, 0.8 * k1 * y - 0.7 * t + p2
    a2, b2 = k2 * x - 1.3 * t + p3, 1.2 * k2 * y + 0.8 * t + p4
    u = -math.sin(a1) * math.sin(b1) * 0.8 * k1 - 0.5 * math.sin(a2) * math.sin(b2) * 1.2 * k2
    v = -(math.cos(a1) * math.cos(b1) * k1 + 0.5 * math.cos(a2) * math.cos(b2) * k2)
    return u / (0.8 * k1 + 0.6 * k2), v / (k1 + 0.5 * k2)


# -- puffs -------------------------------------------------------------------------

@dataclass(slots=True)
class SmokePuff:
    x: float
    y: float
    vx: float
    vy: float
    age: float                  # negative while the puff is still waiting to be released
    lifetime: float
    start_radius: float
    end_radius: float
    peak_alpha: float
    turbulence: float
    buoyancy: float
    spin: float
    variant: int
    phase: tuple[float, float, float, float]
    tint_from: tuple[int, int, int]
    tint_to: tuple[int, int, int]
    rotation: float = 0.0
    radius: float = field(default=0.0)
    alpha: float = field(default=0.0)
    tint: tuple[int, int, int] = field(default=(255, 255, 255))

    def __post_init__(self) -> None:
        self.radius = self.start_radius
        self.tint = self.tint_from


def _mix(first: tuple[int, int, int], second: tuple[int, int, int], amount: float) -> tuple[int, int, int]:
    return tuple(int(round(a + (b - a) * amount)) for a, b in zip(first, second))  # type: ignore[return-value]


def spawn_puffs(rng: random.Random, anchors: list[tuple[float, float]], rgb: tuple[int, int, int],
                count: int, spread: float, ui_scale: float = 1.0) -> list[SmokePuff]:
    """Release a dense, short-lived plume with a few fast wisps around its edge."""
    tint_from = _mix(rgb, (255, 255, 255), 0.52)
    tint_to = _mix(rgb, _COOL, 0.30)
    puffs = []
    for index in range(count):
        # Four out of five sprites are volume-carrying billows. A few smaller,
        # faster wisps break up the edge and make the burst feel turbulent.
        wisp = index % 5 == 2
        anchor_x, anchor_y = rng.choice(anchors)
        angle = rng.uniform(0.0, math.tau)
        spread_factor = 2.8 if not wisp else 4.0
        offset = rng.uniform(1.0, max(1.0, spread * spread_factor)) * ui_scale
        speed = rng.uniform(30.0, 52.0) if wisp else rng.uniform(10.0, 24.0)
        start = rng.uniform(7.0, 11.0) if wisp else rng.uniform(13.0, 19.0)
        end_multiplier = rng.uniform(2.4, 3.0) if wisp else rng.uniform(2.5, 3.2)
        puffs.append(SmokePuff(
            x=anchor_x + math.cos(angle) * offset,
            y=anchor_y + math.sin(angle) * offset,
            vx=math.cos(angle) * speed * ui_scale,
            vy=(math.sin(angle) * speed - rng.uniform(28.0, 48.0)) * ui_scale,
            # All billows enter together; a tiny stagger avoids a mechanical pop.
            age=-rng.uniform(0.0, 0.075),
            lifetime=rng.uniform(0.68, 0.92) if wisp else rng.uniform(0.92, 1.22),
            start_radius=start * ui_scale,
            end_radius=start * end_multiplier * ui_scale,
            peak_alpha=rng.uniform(150, 182) if wisp else rng.uniform(190, 224),
            turbulence=(rng.uniform(48, 68) if wisp else rng.uniform(32, 50)) * ui_scale,
            buoyancy=rng.uniform(82, 122) * ui_scale,
            spin=rng.uniform(-58, 58) if wisp else rng.uniform(-28, 28),
            variant=rng.randrange(TEXTURE_VARIANTS),
            phase=(rng.uniform(0, math.tau), rng.uniform(0, math.tau), rng.uniform(0, math.tau), rng.uniform(0, math.tau)),
            tint_from=tint_from,
            tint_to=tint_to,
            rotation=rng.uniform(0, 360),
        ))
    return puffs


def step_puff(puff: SmokePuff, dt: float, clock: float) -> bool:
    """Advance one puff by ``dt`` seconds. False once it has dissolved."""
    puff.age += dt
    if puff.age < 0.0:
        puff.alpha = 0.0
        return True
    progress = puff.age / max(0.001, puff.lifetime)
    if progress >= 1.0:
        return False
    drag = math.exp(-1.6 * dt)
    puff.vx *= drag
    puff.vy = puff.vy * drag - puff.buoyancy * dt
    flow_x, flow_y = smoke_flow(puff.x, puff.y, clock, puff.phase)
    swirl = puff.turbulence * (0.35 + 0.65 * smoothstep(0.0, 0.6, progress))
    puff.x += (puff.vx + flow_x * swirl) * dt
    puff.y += (puff.vy + flow_y * swirl) * dt
    puff.rotation += puff.spin * dt
    growth = 1.0 - (1.0 - progress) ** 2.4
    puff.radius = puff.start_radius + (puff.end_radius - puff.start_radius) * growth
    # Reach full density almost immediately, hold the dense plume briefly, then
    # dissolve it quickly. Total lifetime stays short so this remains a burst effect.
    puff.alpha = puff.peak_alpha * smoothstep(0.0, 0.06, progress) * (1.0 - smoothstep(0.52, 1.0, progress)) ** 0.85
    puff.tint = _mix(puff.tint_from, puff.tint_to, progress ** 0.8)
    return True
