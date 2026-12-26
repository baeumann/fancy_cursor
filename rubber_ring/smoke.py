"""Soft, drifting smoke for the GPU overlay.

Everything here is plain Python (no OpenGL), so it can be tested anywhere; ``gpu_renderer`` only
uploads the puff textures and moves one sprite per puff.

How it gets its look:

* **Textures:** a few soft puff pictures with domain-warped, multi-octave noise inside a smooth
  falloff, shaded lighter on one side so each puff reads as a little volume instead of a flat disc.
* **Motion:** every puff rises on its own buoyancy and is pushed around by a divergence-free
  (curl) flow field, the usual trick that makes GPU smoke swirl instead of jitter. Turbulence grows
  as the smoke ages.
* **Life:** puffs start small, billow outwards, fade in quickly and dissolve slowly; the colour
  starts bright and cools to a deeper, greyer tone. A burst is released over a fraction of a second
  (a plume), mixing big slow *billows* with small fast *wisps*.
"""
from __future__ import annotations

import math
import random
from dataclasses import dataclass, field

TEXTURE_SIZE = 64
TEXTURE_VARIANTS = 5
_COOL = (70, 80, 96)          # the grey-blue smoke cools towards (mixed with the burst colour)


def _clamp(value: float, low: float = 0.0, high: float = 1.0) -> float:
    return low if value < low else high if value > high else value


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = _clamp((x - edge0) / (edge1 - edge0))
    return t * t * (3.0 - 2.0 * t)


# -- textures ------------------------------------------------------------------

def build_puff_texture(seed: int, size: int = TEXTURE_SIZE) -> bytes:
    """One soft puff as ``size x size`` RGBA bytes (straight alpha, near-white so it can be tinted)."""
    rng = random.Random(seed)
    lattices = {cells: [[rng.random() for _ in range(cells + 2)] for _ in range(cells + 2)] for cells in (3, 5, 9, 14)}

    def noise(u: float, v: float, cells: int) -> float:
        gx, gy = _clamp(u, 0.0, 0.9999) * cells, _clamp(v, 0.0, 0.9999) * cells     # clamped, not wrapped: no seams
        ix, iy = int(gx), int(gy)
        fx, fy = gx - ix, gy - iy
        sx, sy = fx * fx * (3 - 2 * fx), fy * fy * (3 - 2 * fy)
        lattice = lattices[cells]
        top = lattice[iy][ix] + (lattice[iy][ix + 1] - lattice[iy][ix]) * sx
        bottom = lattice[iy + 1][ix] + (lattice[iy + 1][ix + 1] - lattice[iy + 1][ix]) * sx
        return top + (bottom - top) * sy

    data = bytearray(size * size * 4)
    for j in range(size):
        v = (j + 0.5) / size
        y = v * 2.0 - 1.0
        for i in range(size):
            u = (i + 0.5) / size
            x = u * 2.0 - 1.0
            radius = math.hypot(x, y)
            offset = (j * size + i) * 4
            if radius >= 1.0:
                data[offset:offset + 4] = b"\xff\xff\xff\x00"
                continue
            # domain warp first: the swirl is what makes it look like billowing smoke
            warped_u = u + 0.24 * (noise(v, u, 3) - 0.5)
            warped_v = v + 0.24 * (noise(u + 0.37, v + 0.71, 3) - 0.5)
            billow = 0.65 * noise(warped_u, warped_v, 3) + 0.35 * noise(warped_u, warped_v, 5)
            # ridged noise gives thin darker/lighter veins, like the folds inside real smoke
            vein = 1.0 - abs(2.0 * noise(warped_u + 0.2, warped_v + 0.5, 9) - 1.0)
            fine = noise(warped_u, warped_v, 14)
            detail = _clamp(0.68 * billow + 0.20 * vein + 0.12 * fine)
            falloff = 1.0 - smoothstep(0.0, 1.0, radius)
            alpha = _clamp(falloff ** 1.25 * (0.10 + 1.45 * detail ** 1.6))
            light = _clamp(0.5 - 0.32 * x - 0.32 * y)
            shade = 0.82 + 0.18 * (0.55 * light + 0.45 * detail)
            level = int(255 * _clamp(shade))
            data[offset:offset + 4] = bytes((level, level, level, int(255 * alpha)))
    return bytes(data)


# -- the flow field ----------------------------------------------------------------

def smoke_flow(x: float, y: float, t: float, phase: tuple[float, float, float, float]) -> tuple[float, float]:
    """Velocity of a divergence-free swirling flow (the curl of a stream function), about +-1 in each axis."""
    p1, p2, p3, p4 = phase
    k1, k2 = 0.045, 0.11
    a1, b1 = k1 * x + 0.9 * t + p1, 0.8 * k1 * y - 0.7 * t + p2
    a2, b2 = k2 * x - 1.3 * t + p3, 1.2 * k2 * y + 0.8 * t + p4
    # psi = sin(a1) cos(b1) + 0.5 sin(a2) cos(b2);  u = dpsi/dy, v = -dpsi/dx
    u = -math.sin(a1) * math.sin(b1) * 0.8 * k1 - 0.5 * math.sin(a2) * math.sin(b2) * 1.2 * k2
    v = -(math.cos(a1) * math.cos(b1) * k1 + 0.5 * math.cos(a2) * math.cos(b2) * k2)
    return u / (0.8 * k1 + 0.6 * k2) * 1.0, v / (k1 + 0.5 * k2) * 1.0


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
    peak_alpha: float           # 0..255 at the brightest moment (overlapping puffs add up)
    turbulence: float           # how strongly the flow pushes it (px/s)
    buoyancy: float             # upward acceleration (px/s^2)
    spin: float                 # degrees per second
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
    """A burst of puffs around the anchor points: roughly 60 % slow billows and 40 % quick wisps."""
    tint_from = _mix(rgb, (255, 255, 255), 0.38)
    tint_to = _mix(rgb, _COOL, 0.55)
    puffs = []
    for index in range(count):
        wisp = index % 5 in (1, 3)
        anchor_x, anchor_y = rng.choice(anchors)
        angle = rng.uniform(0.0, math.tau)
        offset = rng.uniform(0.5, max(0.5, spread)) * ui_scale
        speed = rng.uniform(14.0, 46.0) if wisp else rng.uniform(6.0, 22.0)
        start = rng.uniform(5.0, 8.0) if wisp else rng.uniform(10.0, 16.0)
        puffs.append(SmokePuff(
            x=anchor_x + math.cos(angle) * offset,
            y=anchor_y + math.sin(angle) * offset,
            vx=math.cos(angle) * speed * ui_scale,
            vy=(math.sin(angle) * speed - rng.uniform(10.0, 24.0)) * ui_scale,
            age=-rng.uniform(0.0, 0.35 if wisp else 0.5),
            lifetime=rng.uniform(0.9, 1.5) if wisp else rng.uniform(1.4, 2.2),
            start_radius=start * ui_scale,
            end_radius=start * (rng.uniform(2.0, 2.8) if wisp else rng.uniform(2.6, 3.8)) * ui_scale,
            peak_alpha=rng.uniform(190, 255) if wisp else rng.uniform(135, 210),
            turbulence=(rng.uniform(26, 48) if wisp else rng.uniform(16, 32)) * ui_scale,
            buoyancy=rng.uniform(34, 62) * ui_scale,
            spin=rng.uniform(-60, 60) if wisp else rng.uniform(-25, 25),
            variant=rng.randrange(TEXTURE_VARIANTS),
            phase=(rng.uniform(0, math.tau), rng.uniform(0, math.tau), rng.uniform(0, math.tau), rng.uniform(0, math.tau)),
            tint_from=tint_from,
            tint_to=tint_to,
            rotation=rng.uniform(0, 360),
        ))
    return puffs


def step_puff(puff: SmokePuff, dt: float, clock: float) -> bool:
    """Advance one puff by ``dt`` seconds (``clock`` drives the flow). False once it has dissolved."""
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
    swirl = puff.turbulence * (0.35 + 0.65 * smoothstep(0.0, 0.6, progress))     # older smoke is more turbulent
    puff.x += (puff.vx + flow_x * swirl) * dt
    puff.y += (puff.vy + flow_y * swirl) * dt
    puff.rotation += puff.spin * dt
    growth = 1.0 - (1.0 - progress) ** 2.4
    puff.radius = puff.start_radius + (puff.end_radius - puff.start_radius) * growth
    puff.alpha = puff.peak_alpha * smoothstep(0.0, 0.12, progress) * (1.0 - smoothstep(0.42, 1.0, progress)) ** 1.1
    puff.tint = _mix(puff.tint_from, puff.tint_to, progress ** 0.8)
    return True
