#!/usr/bin/env python3
"""Generate the GlassTorrent source icon: src-tauri/app-icon.png (1024x1024).

Draws a liquid-glass droplet (cyan-to-blue vertical gradient, glossy
highlight, bright rim) with a white download arrow in the middle, using
only Pillow. CI runs this, then `npx tauri icon src-tauri/app-icon.png`
fans the PNG out into every platform size under src-tauri/icons/ — which
is why neither file is committed (see .gitignore).

Usage:
    python3 scripts/make_icons.py
"""

from __future__ import annotations

import math
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

SIZE = 1024

# Vertical gradient stops for the droplet body: (position 0..1, RGB).
# Pale glassy cyan at the tip deepening to a saturated blue at the base.
GRADIENT_STOPS = [
    (0.00, (186, 242, 255)),
    (0.35, (103, 213, 252)),
    (0.70, (56, 160, 248)),
    (1.00, (37, 84, 235)),
]


def _cubic_bezier(p0, p1, p2, p3, steps=80):
    """Sample a cubic Bézier curve as a list of (x, y) points."""
    points = []
    for i in range(steps + 1):
        t = i / steps
        u = 1 - t
        x = u**3 * p0[0] + 3 * u**2 * t * p1[0] + 3 * u * t**2 * p2[0] + t**3 * p3[0]
        y = u**3 * p0[1] + 3 * u**2 * t * p1[1] + 3 * u * t**2 * p2[1] + t**3 * p3[1]
        points.append((x, y))
    return points


def droplet_points() -> list[tuple[float, float]]:
    """Outline of a teardrop: pointed tip at top, round belly at bottom."""
    tip = (512, 64)
    left = (196, 648)   # widest point, left
    right = (828, 648)  # widest point, right
    centre_y, radius = 648, 316

    points = []
    # Left flank: tip curving out to the widest point.
    points += _cubic_bezier(tip, (498, 280), (196, 452), left)
    # Round belly: semicircle from left, under the bottom, to right.
    for i in range(1, 81):
        angle = math.pi - (i / 80) * math.pi  # pi -> 0, through the bottom
        points.append(
            (512 + radius * math.cos(angle), centre_y + radius * math.sin(angle))
        )
    # Right flank back up to the tip.
    points += _cubic_bezier(right, (828, 452), (526, 280), tip)
    return points


def _lerp(a: int, b: int, t: float) -> int:
    return round(a + (b - a) * t)


def _gradient_colour(t: float) -> tuple[int, int, int]:
    for (t0, c0), (t1, c1) in zip(GRADIENT_STOPS, GRADIENT_STOPS[1:]):
        if t0 <= t <= t1:
            local = 0.0 if t1 == t0 else (t - t0) / (t1 - t0)
            return tuple(_lerp(c0[i], c1[i], local) for i in range(3))
    return GRADIENT_STOPS[-1][1]


def build_icon() -> Image.Image:
    """Render the 1024x1024 RGBA icon and return it (no file I/O)."""
    outline = droplet_points()

    # Droplet mask, lightly blurred so the edge anti-aliases smoothly.
    mask = Image.new("L", (SIZE, SIZE), 0)
    ImageDraw.Draw(mask).polygon(outline, fill=255)
    mask = mask.filter(ImageFilter.GaussianBlur(2))

    # Gradient body clipped to the droplet.
    body = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    body_draw = ImageDraw.Draw(body)
    for y in range(SIZE):
        body_draw.line([(0, y), (SIZE, y)], fill=(*_gradient_colour(y / SIZE), 255))
    body.putalpha(mask)

    icon = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))

    # Soft drop shadow under the droplet.
    shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    shadow.paste((15, 45, 110, 130), (0, 26), mask)
    icon.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(24)))

    icon.alpha_composite(body)
    draw = ImageDraw.Draw(icon, "RGBA")

    # Bright glass rim around the edge.
    draw.line(outline + [outline[0]], fill=(255, 255, 255, 170), width=7, joint="curve")

    # Inner refraction: a fainter, inset copy of the outline.
    inset = [
        (512 + (x - 512) * 0.90, 512 + (y - 512) * 0.90) for x, y in outline
    ]
    draw.line(inset + [inset[0]], fill=(255, 255, 255, 55), width=10, joint="curve")

    # Glossy highlight: a tilted soft ellipse on the upper-left of the belly.
    gloss = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    gloss_draw = ImageDraw.Draw(gloss)
    gloss_draw.ellipse([300, 330, 500, 640], fill=(255, 255, 255, 110))
    gloss = gloss.rotate(18, resample=Image.BICUBIC, center=(400, 485))
    gloss = gloss.filter(ImageFilter.GaussianBlur(28))
    # Keep the gloss inside the droplet.
    gloss.putalpha(
        Image.composite(
            gloss.getchannel("A"), Image.new("L", (SIZE, SIZE), 0), mask
        )
    )
    icon.alpha_composite(gloss)

    # Small specular dot near the tip.
    draw = ImageDraw.Draw(icon, "RGBA")
    draw.ellipse([458, 218, 506, 286], fill=(255, 255, 255, 105))

    # Download arrow, centred in the belly, with a soft shadow for depth.
    arrow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    arrow_draw = ImageDraw.Draw(arrow)
    # Shaft.
    arrow_draw.rounded_rectangle([466, 452, 558, 700], radius=30, fill=(255, 255, 255, 255))
    # Head.
    arrow_draw.polygon([(374, 642), (650, 642), (512, 824)], fill=(255, 255, 255, 255))

    arrow_shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    arrow_shadow.paste((10, 50, 130, 140), (0, 12), arrow.getchannel("A"))
    icon.alpha_composite(arrow_shadow.filter(ImageFilter.GaussianBlur(10)))
    icon.alpha_composite(arrow)

    return icon


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    out = repo_root / "src-tauri" / "app-icon.png"
    out.parent.mkdir(parents=True, exist_ok=True)
    build_icon().save(out, format="PNG")
    print(f"Wrote {out} ({SIZE}x{SIZE})")


if __name__ == "__main__":
    main()
