#!/usr/bin/env python3
"""Generate the Lumen wallpaper family and its compact framebuffer data.

Requires: Python 3.10+, numpy, Pillow, and google-chrome for SVG rasterisation.
All randomness is seeded; repeated runs produce identical assets.
"""

from __future__ import annotations

import argparse
import colorsys
import hashlib
import math
import shutil
import struct
import subprocess
import tempfile
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont


ROOT = Path(__file__).resolve().parent
WIDTH = 1024
HEIGHT = 768
SUPERSAMPLE = 2
SEED = 0x4C554D45  # "LUME"


# ---------------------------------------------------------------------------
# Small colour / geometry helpers
# ---------------------------------------------------------------------------


def hx(value: str) -> tuple[int, int, int]:
    value = value.lstrip("#")
    return tuple(int(value[i : i + 2], 16) for i in (0, 2, 4))  # type: ignore[return-value]


def rgb(value: tuple[int, int, int]) -> str:
    return "#%02x%02x%02x" % tuple(max(0, min(255, int(round(c)))) for c in value)


def mix(a: str, b: str, amount: float) -> str:
    ca, cb = hx(a), hx(b)
    return rgb(tuple(ca[i] * (1.0 - amount) + cb[i] * amount for i in range(3)))  # type: ignore[arg-type]


def grade(colour: str, saturation: float = 1.0, lift: float = 0.0, darken: float = 0.0) -> str:
    """Variant grading in HSL, kept deterministic and dependency-free."""
    r, g, b = (c / 255.0 for c in hx(colour))
    h, l, s = colorsys.rgb_to_hls(r, g, b)
    s = min(1.0, max(0.0, s * saturation))
    l = min(1.0, max(0.0, l + lift - darken))
    return rgb(tuple(int(round(c * 255.0)) for c in colorsys.hls_to_rgb(h, l, s)))  # type: ignore[arg-type]


def catmull_rom(points: list[tuple[float, float]] | tuple[tuple[float, float], ...], samples: int) -> np.ndarray:
    """Sample a uniform Catmull-Rom spline through the supplied guide points."""
    p = np.asarray(points, dtype=np.float64)
    ext = np.vstack((2.0 * p[0] - p[1], p, 2.0 * p[-1] - p[-2]))
    seg_count = len(p) - 1
    u = np.linspace(0.0, float(seg_count), samples)
    out = np.empty((samples, 2), dtype=np.float64)
    for k, value in enumerate(u):
        i = min(int(value), seg_count - 1)
        t = value - i
        p0, p1, p2, p3 = ext[i], ext[i + 1], ext[i + 2], ext[i + 3]
        t2, t3 = t * t, t * t * t
        out[k] = 0.5 * (
            2.0 * p1
            + (-p0 + p2) * t
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3
        )
    return out


def cubic_bezier(points: list[tuple[float, float]] | tuple[tuple[float, float], ...], samples: int) -> np.ndarray:
    """Sample a cubic Bezier from four control points."""
    p = np.asarray(points, dtype=np.float64)
    t = np.linspace(0.0, 1.0, samples)[:, None]
    omt = 1.0 - t
    return omt**3 * p[0] + 3.0 * omt**2 * t * p[1] + 3.0 * omt * t**2 * p[2] + t**3 * p[3]


def hermite_profile(values: list[float], t: np.ndarray) -> np.ndarray:
    """Smooth interpolation of sparsely specified scalar profiles."""
    v = np.asarray(values, dtype=np.float64)
    if len(v) == 1:
        return np.full_like(t, v[0])
    x = np.linspace(0.0, 1.0, len(v))
    m = np.zeros_like(v)
    m[1:-1] = (v[2:] - v[:-2]) / (x[2:] - x[:-2])
    m[0] = (v[1] - v[0]) / (x[1] - x[0])
    m[-1] = 0.0
    idx = np.clip(np.searchsorted(x, t, side="right") - 1, 0, len(v) - 2)
    h = x[idx + 1] - x[idx]
    u = (t - x[idx]) / h
    u2, u3 = u * u, u * u * u
    return (
        (2 * u3 - 3 * u2 + 1) * v[idx]
        + (u3 - 2 * u2 + u) * h * m[idx]
        + (-2 * u3 + 3 * u2) * v[idx + 1]
        + (u3 - u2) * h * m[idx + 1]
    )


class RibbonGeometry:
    def __init__(
        self,
        guide: list[tuple[float, float]] | tuple[tuple[float, float], ...],
        widths: list[float],
        crease: list[float] | None = None,
        samples: int = 120,
    ) -> None:
        self.t = np.linspace(0.0, 1.0, samples)
        self.c = cubic_bezier(guide, samples) if len(guide) == 4 else catmull_rom(guide, samples)
        tangent = np.gradient(self.c, axis=0)
        tangent /= np.maximum(1e-9, np.linalg.norm(tangent, axis=1, keepdims=True))
        self.n = np.column_stack((-tangent[:, 1], tangent[:, 0]))
        raw_w = np.maximum(0.0, hermite_profile(widths, self.t))
        # A curved ribbon's concave edge cannot have a radius smaller than the
        # local centreline radius without forming a sharp cusp. Instead of
        # pinching the ribbon there, keep its full width and slide the centreline
        # toward the outside of the bend so the inner edge stays smooth and the
        # outer edge flares naturally (like a bent sheet of glass).
        deriv = np.gradient(self.c, axis=0)
        second = np.gradient(deriv, axis=0)
        speed = np.maximum(1e-6, np.linalg.norm(deriv, axis=1))
        signed_curv = (deriv[:, 0] * second[:, 1] - deriv[:, 1] * second[:, 0]) / (speed**3)
        radius = 1.0 / np.maximum(np.abs(signed_curv), 1e-6)
        # A rounded, soft point rather than a razor-sharp cusp.
        self.w = raw_w * np.sqrt(np.clip(1.0 - self.t**10, 0.0, 1.0))
        inner_limit = 0.48 * radius
        excess = np.maximum(0.0, self.w - inner_limit)
        inner_sign = np.where(signed_curv >= 0.0, 1.0, -1.0)
        self.c = self.c - self.n * (inner_sign * excess)[:, None]
        self.u_c = np.clip(
            hermite_profile(crease if crease is not None else [0.08, -0.08, 0.08, 0.0], self.t),
            -0.82,
            0.82,
        )

    def point(self, t_index: int, u: float) -> np.ndarray:
        return self.c[t_index] + self.n[t_index] * self.w[t_index] * u

    def edge(self, side: float) -> np.ndarray:
        return self.c + self.n * self.w[:, None] * side

    def crease_points(self) -> np.ndarray:
        return self.c + self.n * (self.w * self.u_c)[:, None]

    def band(self, u0: float, u1: float, t0: float = 0.0, t1: float = 1.0) -> np.ndarray:
        """Polygon between transverse coordinates u0 and u1 over [t0, t1]."""
        mask = (self.t >= t0) & (self.t <= t1)
        c, n, w = self.c[mask], self.n[mask], self.w[mask]
        a = c + n * w[:, None] * u0
        b = c + n * w[:, None] * u1
        return np.vstack((a, b[::-1]))

    def subpath(self, points: np.ndarray, t0: float = 0.04, t1: float = 0.96) -> np.ndarray:
        mask = (self.t >= t0) & (self.t <= t1)
        return points[mask]

    def sample(self, ts: np.ndarray, us: np.ndarray) -> np.ndarray:
        """Evaluate the projected ribbon at arbitrary (t, u) parameter pairs."""
        ts = np.clip(np.asarray(ts, dtype=np.float64), 0.0, 1.0)
        us = np.asarray(us, dtype=np.float64)
        cx = np.interp(ts, self.t, self.c[:, 0])
        cy = np.interp(ts, self.t, self.c[:, 1])
        nx = np.interp(ts, self.t, self.n[:, 0])
        ny = np.interp(ts, self.t, self.n[:, 1])
        ww = np.interp(ts, self.t, self.w)
        return np.column_stack((cx + nx * ww * us, cy + ny * ww * us))


# ---------------------------------------------------------------------------
# SVG authoring
# ---------------------------------------------------------------------------


class Scene:
    def __init__(self) -> None:
        self.defs: list[str] = []
        self.body: list[str] = []
        self.counter = 0
        self._filters: dict[float, str] = {}

    def uid(self, stem: str) -> str:
        self.counter += 1
        return f"{stem}_{self.counter}"

    def filter(self, sigma: float) -> str:
        sigma = round(float(sigma), 2)
        if sigma not in self._filters:
            name = self.uid("blur").replace(".", "_").replace("-", "m")
            self.defs.append(
                f'<filter id="{name}" filterUnits="userSpaceOnUse" '
                f'x="-160" y="-160" width="1360" height="1100" '
                f'color-interpolation-filters="sRGB">'
                f'<feGaussianBlur stdDeviation="{sigma}"/></filter>'
            )
            self._filters[sigma] = name
        return self._filters[sigma]

    def lin(
        self,
        p0: np.ndarray | tuple[float, float],
        p1: np.ndarray | tuple[float, float],
        stops: list[tuple[float, str, float]],
    ) -> str:
        name = self.uid("lg")
        parts = []
        for offset, colour, opacity in stops:
            parts.append(f'<stop offset="{offset:.3f}" stop-color="{colour}" stop-opacity="{opacity:.3f}"/>')
        self.defs.append(
            f'<linearGradient id="{name}" gradientUnits="userSpaceOnUse" '
            f'x1="{p0[0]:.2f}" y1="{p0[1]:.2f}" x2="{p1[0]:.2f}" y2="{p1[1]:.2f}">'
            + "".join(parts)
            + "</linearGradient>"
        )
        return name

    def clip(self, d: str) -> str:
        name = self.uid("cp")
        self.defs.append(f'<clipPath id="{name}"><path d="{d}"/></clipPath>')
        return name


def path_d(points: np.ndarray, closed: bool = True) -> str:
    body = "M" + " L".join(f"{x:.2f},{y:.2f}" for x, y in points)
    return body + (" Z" if closed else "")


def ellipse_d(cx: float, cy: float, rx: float, ry: float, angle: float = 0.0) -> str:
    # Four cubic Beziers; angle is in degrees.
    ca, sa = math.cos(math.radians(angle)), math.sin(math.radians(angle))
    k = 0.5522847498
    pts = [(rx, 0), (rx, ry * k), (rx * k, ry), (0, ry), (-rx * k, ry), (-rx, ry * k),
           (-rx, 0), (-rx, -ry * k), (-rx * k, -ry), (0, -ry), (rx * k, -ry), (rx, -ry * k), (rx, 0)]
    # Use smooth closed path with straight segments sampled around an ellipse (72 points).
    sample = []
    for i in range(72):
        theta = i * math.tau / 72.0
        x, y = rx * math.cos(theta), ry * math.sin(theta)
        sample.append((cx + x * ca - y * sa, cy + x * sa + y * ca))
    return path_d(np.asarray(sample), closed=True)


def add_ribbon(
    scene: Scene,
    geom: RibbonGeometry,
    colours: tuple[str, str, str, str],
    deep: str,
    *,
    opacity: float = 0.68,
    lit: str = "auto",
    shadow: tuple[float, float, float, float] = (7.0, 11.0, 13.0, 0.15),
    glow: tuple[float, float, float] = (0.22, 22.0, 0.0),
    sheen: float = 0.48,
    crease_strength: float = 1.0,
    edge_strength: float = 1.0,
    deep_override: str | None = None,
    tip_glint: bool = True,
    clip_overlays: bool = True,
    folds: list[tuple[float, float, float, str]] | None = None,
) -> None:
    """Draw one translucent folded ribbon with analytic highlights and shadow."""
    d = path_d(geom.band(-1.0, 1.0))
    clip_id = scene.clip(d)
    base_pt, tip_pt = geom.c[0], geom.c[-1]
    main_grad = scene.lin(
        base_pt,
        tip_pt,
        [(0.0, colours[0], 1.0), (0.28, colours[1], 1.0), (0.66, colours[2], 1.0), (1.0, colours[3], 1.0)],
    )

    # Soft cast shadow and atmospheric glow sit below the ribbon itself.
    if shadow[3] > 0.001:
        shadow_alpha = min(0.42, shadow[3] * 1.24)
        scene.body.append(
            f'<path d="{d}" fill="{deep}" opacity="{shadow_alpha:.3f}" '
            f'filter="url(#{scene.filter(shadow[2] + 1.5)})" '
            f'transform="translate({shadow[0]:.2f} {shadow[1]:.2f})"/>'
        )
    if glow[0] > 0.001:
        glow_dy = glow[2] if len(glow) > 2 else 0.0
        scene.body.append(
            f'<path d="{d}" fill="{deep_override or colours[1]}" opacity="{glow[0]:.3f}" '
            f'filter="url(#{scene.filter(glow[1])})" transform="translate(0 {glow_dy:.2f})"/>'
        )

    if lit == "auto":
        # Choose the side of the strip whose transverse direction faces the
        # upper-left key light. Screen-space Y points down, so +N is visual right.
        light = np.array([-0.72, -0.69])
        mid_slice = slice(int(len(geom.t) * 0.18), int(len(geom.t) * 0.82))
        s = 1.0 if float(np.sum(geom.n[mid_slice] @ light)) >= 0.0 else -1.0
    else:
        s = 1.0 if lit == "left" else -1.0
    # Cross gradients for the two facets.
    k = int(len(geom.t) * 0.54)
    w_k = max(1.0, geom.w[k])
    p_lit_edge = geom.point(k, s)
    p_shadow_edge = geom.point(k, -s)
    p_fold = geom.point(k, float(geom.u_c[k]))
    lit_grad = scene.lin(
        p_lit_edge,
        p_fold,
        [(0.0, "#ffffff", 0.64), (0.42, "#fbfdff", 0.27), (1.0, "#ffffff", 0.0)],
    )
    shade_colour = deep_override or deep
    shade_grad = scene.lin(
        p_shadow_edge,
        p_fold,
        [(0.0, shade_colour, 0.46), (0.46, shade_colour, 0.17), (1.0, shade_colour, 0.0)],
    )

    # Longitudinal glass sheen on the lit side of the fold.
    sheen_lo, sheen_hi = (0.20, 0.80) if s > 0 else (-0.80, -0.20)
    sheen_d = path_d(geom.band(sheen_lo, sheen_hi, 0.13, 0.70))
    sheen_k0, sheen_k1 = int(len(geom.t) * 0.15), int(len(geom.t) * 0.70)
    sheen_grad = scene.lin(
        geom.c[sheen_k0],
        geom.c[sheen_k1],
        [(0.0, "#ffffff", 0.0), (0.23, "#ffffff", 0.52), (0.58, "#ffffff", 0.42), (1.0, "#ffffff", 0.0)],
    )

    # Folded crease: one soft shadow stroke and two fine light strokes.
    crease_path = path_d(geom.subpath(geom.crease_points(), 0.025, 0.975), closed=False)
    lit_edge_pts = geom.subpath(geom.edge(s), 0.04, 0.93)
    shadow_edge_pts = geom.subpath(geom.edge(-s), 0.04, 0.93)
    lit_edge_path = path_d(lit_edge_pts, closed=False)
    shadow_edge_path = path_d(shadow_edge_pts, closed=False)
    crease_hl_grad = scene.lin(
        geom.c[0],
        geom.c[-1],
        [
            (0.0, "#ffffff", 0.0),
            (0.10, "#ffffff", 0.34 * crease_strength),
            (0.52, "#ffffff", 0.72 * crease_strength),
            (0.88, "#ffffff", 0.28 * crease_strength),
            (1.0, "#ffffff", 0.0),
        ],
    )
    edge_hl_grad = scene.lin(
        geom.c[0],
        geom.c[-1],
        [
            (0.0, "#ffffff", 0.0),
            (0.12, "#ffffff", 0.60 * edge_strength),
            (0.56, "#ffffff", 0.82 * edge_strength),
            (0.90, "#ffffff", 0.32 * edge_strength),
            (1.0, "#ffffff", 0.0),
        ],
    )

    parts: list[str] = [f'<g opacity="{opacity:.3f}">']
    parts.append(f'<path d="{d}" fill="url(#{main_grad})"/>')
    if clip_overlays:
        parts.append(f'<g clip-path="url(#{clip_id})">')
    # Facet polygons meet exactly on the fold.
    if s > 0:
        lit_band = np.vstack(
            (geom.c + geom.n * (geom.w * float(1.0))[:, None],
             (geom.c + geom.n * (geom.w * geom.u_c)[:, None])[::-1])
        )
        shade_band = np.vstack(
            ((geom.c + geom.n * (geom.w * geom.u_c)[:, None]),
             (geom.c + geom.n * (geom.w * -1.0)[:, None])[::-1])
        )
    else:
        lit_band = np.vstack(
            ((geom.c + geom.n * (geom.w * geom.u_c)[:, None]),
             (geom.c + geom.n * (geom.w * -1.0)[:, None])[::-1])
        )
        shade_band = np.vstack(
            (geom.c + geom.n * (geom.w * float(1.0))[:, None],
             (geom.c + geom.n * (geom.w * geom.u_c)[:, None])[::-1])
        )
    parts.append(f'<path d="{path_d(lit_band)}" fill="url(#{lit_grad})"/>')
    parts.append(f'<path d="{path_d(shade_band)}" fill="url(#{shade_grad})"/>')
    if sheen > 0.001:
        parts.append(
            f'<path d="{sheen_d}" fill="url(#{sheen_grad})" opacity="{sheen:.3f}" '
            f'filter="url(#{scene.filter(6.5)})"/>'
        )
    # Optional transverse folds make the surface read as a folded ribbon rather
    # than a single flat petal. Each fold sweeps across the full width at an angle.
    fold_line_paths: list[str] = []
    for fold_t, fold_skew, fold_strength, fold_tone in folds or []:
        us = np.linspace(-1.0, 1.0, 29)
        ts_fold = np.clip(fold_t + fold_skew * us, 0.03, 0.955)
        fold_pts = geom.sample(ts_fold, us)
        fold_line_paths.append(path_d(fold_pts, closed=False))
        ss = np.linspace(0.0, 1.0, 18)[1:]
        right_curve = geom.sample(ts_fold[-1] * (1.0 - ss) + 0.992 * ss, np.ones_like(ss))
        us_tip = us[::-1][1:-1]
        tip_curve = geom.sample(np.full_like(us_tip, 0.992), us_tip)
        left_ss = ss[::-1][:-1]
        left_curve = geom.sample(ts_fold[0] * (1.0 - left_ss) + 0.992 * left_ss, -np.ones_like(left_ss))
        fold_poly = np.vstack((fold_pts, right_curve, tip_curve, left_curve))
        centre_fold = geom.sample(np.array([fold_t]), np.array([0.0]))[0]
        tip_anchor = geom.c[-1]
        if fold_tone == "light":
            tone_colour = "#ffffff"
        else:
            tone_colour = shade_colour
        fold_grad = scene.lin(
            centre_fold,
            tip_anchor,
            [
                (0.0, tone_colour, fold_strength),
                (0.28, tone_colour, fold_strength * 0.78),
                (0.68, tone_colour, fold_strength * 0.40),
                (1.0, tone_colour, fold_strength * 0.10),
            ],
        )
        parts.append(
            f'<path d="{path_d(fold_poly)}" fill="url(#{fold_grad})"/>'
        )
        fold_hl_colour = "#ffffff" if fold_tone != "light" else "#ffffff"
        fold_hl = scene.lin(
            fold_pts[0],
            fold_pts[-1],
            [
                (0.0, fold_hl_colour, 0.0),
                (0.16, fold_hl_colour, 0.26 * fold_strength + 0.08),
                (0.54, fold_hl_colour, 0.44 * fold_strength + 0.10),
                (0.84, fold_hl_colour, 0.22 * fold_strength + 0.05),
                (1.0, fold_hl_colour, 0.0),
            ],
        )
        if fold_tone != "light":
            parts.append(
                f'<path d="{path_d(fold_pts, closed=False)}" fill="none" stroke="{shade_colour}" '
                f'stroke-width="5.2" stroke-linecap="round" opacity="{0.28 * fold_strength:.3f}" '
                f'filter="url(#{scene.filter(3.6)})"/>'
            )
        parts.append(
            f'<path d="{path_d(fold_pts, closed=False)}" fill="none" stroke="url(#{fold_hl})" '
            f'stroke-width="2.8" stroke-linecap="round" filter="url(#{scene.filter(1.6)})"/>'
        )
        parts.append(
            f'<path d="{path_d(fold_pts, closed=False)}" fill="none" stroke="url(#{fold_hl})" '
            f'stroke-width="1.0" stroke-linecap="round"/>'
        )
    # Inner edge occlusion and crease shadow.
    parts.append(
        f'<path d="{shadow_edge_path}" fill="none" stroke="{shade_colour}" '
        f'stroke-width="{max(4.0, min(14.0, 0.11 * float(np.max(geom.w)))):.2f}" '
        f'stroke-linecap="round" opacity="{0.20 * crease_strength:.3f}" '
        f'filter="url(#{scene.filter(5.0)})"/>'
    )
    parts.append(
        f'<path d="{crease_path}" fill="none" stroke="{shade_colour}" '
        f'stroke-width="{max(5.0, min(15.0, 0.12 * float(np.max(geom.w)))):.2f}" '
        f'stroke-linecap="round" opacity="{0.20 * crease_strength:.3f}" '
        f'filter="url(#{scene.filter(4.2)})"/>'
    )
    parts.append(
        f'<path d="{crease_path}" fill="none" stroke="url(#{crease_hl_grad})" '
        f'stroke-width="3.2" stroke-linecap="round" opacity="0.90" '
        f'filter="url(#{scene.filter(1.25)})"/>'
    )
    parts.append(
        f'<path d="{crease_path}" fill="none" stroke="url(#{crease_hl_grad})" '
        f'stroke-width="1.05" stroke-linecap="round" opacity="0.88"/>'
    )
    # Lit silhouette edge catches the key light.
    parts.append(
        f'<path d="{lit_edge_path}" fill="none" stroke="url(#{edge_hl_grad})" '
        f'stroke-width="3.6" stroke-linecap="round" opacity="0.92" '
        f'filter="url(#{scene.filter(1.4)})"/>'
    )
    parts.append(
        f'<path d="{lit_edge_path}" fill="none" stroke="url(#{edge_hl_grad})" '
        f'stroke-width="1.25" stroke-linecap="round" opacity="0.92"/>'
    )
    if tip_glint:
        k = int(len(geom.t) * 0.88)
        c = geom.c[k]
        glint_grad_name = scene.uid("rg")
        scene.defs.append(
            f'<radialGradient id="{glint_grad_name}" gradientUnits="userSpaceOnUse" '
            f'cx="{c[0]:.2f}" cy="{c[1]:.2f}" r="{max(18.0, float(geom.w[k]) * 1.05):.2f}">'
            f'<stop offset="0" stop-color="#ffffff" stop-opacity="0.64"/>'
            f'<stop offset="0.5" stop-color="#ffffff" stop-opacity="0.16"/>'
            f'<stop offset="1" stop-color="#ffffff" stop-opacity="0"/>'
            "</radialGradient>"
        )
        parts.append(f'<circle cx="{c[0]:.2f}" cy="{c[1]:.2f}" r="{max(22.0, float(geom.w[k]) * 1.15):.2f}" fill="url(#{glint_grad_name})"/>')
    if clip_overlays:
        parts.append("</g>")
    parts.append(
        f'<path d="{d}" fill="none" stroke="#ffffff" stroke-width="1.1" '
        f'stroke-opacity=".12" stroke-linejoin="round"/>'
    )
    parts.append("</g>")
    scene.body.append("".join(parts))


# ---------------------------------------------------------------------------
# Artwork
# ---------------------------------------------------------------------------


def build_scene(variant: str) -> str:
    # Variant look controls. The geometry stays identical across the family.
    if variant == "soft":
        sat, lift, darken = 0.93, 0.016, 0.0
        alpha_mul, sheen_mul, shadow_mul, glow_mul = 0.89, 0.90, 0.80, 0.90
        cloud_mul, grain = 0.90, 0.84
    elif variant == "vivid":
        sat, lift, darken = 1.18, 0.0, 0.01
        alpha_mul, sheen_mul, shadow_mul, glow_mul = 1.11, 1.08, 1.22, 1.26
        cloud_mul, grain = 1.28, 1.18
    else:
        sat, lift, darken = 1.04, 0.0, 0.0
        alpha_mul, sheen_mul, shadow_mul, glow_mul = 1.02, 1.0, 1.0, 1.02
        cloud_mul, grain = 1.0, 1.0

    def col(c: str) -> str:
        return grade(c, sat, lift, darken)

    def a(value: float, mul: float = alpha_mul, cap: float = 0.97) -> float:
        return min(cap, value * mul)

    scene = Scene()
    # Filters used by the background are registered first so their IDs are stable.
    for sigma in (60, 44, 28, 16, 10, 7):
        scene.filter(sigma)

    bg_stops = [
        (0.0, col("#e6efff"), 1.0),
        (0.34, col("#edf3ff"), 1.0),
        (0.68, col("#f3f1ff"), 1.0),
        (1.0, col("#f8ecf7"), 1.0),
    ]
    scene.defs.append(
        '<linearGradient id="bg" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="1024" y2="768">'
        + "".join(f'<stop offset="{o}" stop-color="{c}"/>' for o, c, _ in bg_stops)
        + "</linearGradient>"
    )
    for gid, cx, cy, radius, colour, op in (
        ("haze_white", 420, 300, 510, "#ffffff", 0.70),
        ("haze_sky", 930, 55, 420, "#b8ddff", 0.46),
        ("haze_blush", 925, 690, 430, "#ffd2e7", 0.43),
        ("haze_lilac", 235, 760, 470, "#d9d5ff", 0.38),
        ("haze_mint", 65, 105, 320, "#c9f0ff", 0.30),
    ):
        scene.defs.append(
            f'<radialGradient id="{gid}" gradientUnits="userSpaceOnUse" '
            f'cx="{cx}" cy="{cy}" r="{radius}">'
            f'<stop offset="0" stop-color="{col(colour)}" stop-opacity="{min(0.9, op * cloud_mul):.3f}"/>'
            f'<stop offset="0.56" stop-color="{col(colour)}" stop-opacity="{min(0.8, op * cloud_mul * 0.45):.3f}"/>'
            f'<stop offset="1" stop-color="{col(colour)}" stop-opacity="0"/>'
            "</radialGradient>"
        )

    b = scene.body
    b.append(f'<rect x="0" y="0" width="{WIDTH}" height="{HEIGHT}" fill="url(#bg)"/>')
    for gid in ("haze_white", "haze_sky", "haze_blush", "haze_lilac", "haze_mint"):
        b.append(f'<rect x="0" y="0" width="{WIDTH}" height="{HEIGHT}" fill="url(#{gid})"/>')

    # Wide, quiet atmospheric ribbons behind the bloom.
    b.append(
        f'<path d="{ellipse_d(780, 40, 420, 150, -14)}" fill="{col("#badcff")}" '
        f'opacity="{min(0.8, 0.24 * cloud_mul):.3f}" filter="url(#{scene.filter(60)})"/>'
    )
    b.append(
        f'<path d="{ellipse_d(965, 675, 350, 185, 26)}" fill="{col("#ffc6dd")}" '
        f'opacity="{min(0.8, 0.23 * cloud_mul):.3f}" filter="url(#{scene.filter(60)})"/>'
    )
    b.append(
        f'<path d="{ellipse_d(700, 520, 360, 180, -32)}" fill="{col("#bcb9ff")}" '
        f'opacity="{min(0.8, 0.16 * cloud_mul):.3f}" filter="url(#{scene.filter(60)})"/>'
    )
    # A large, almost invisible silk sweep guides the eye from upper-left to the bloom.
    whisper_a = RibbonGeometry(
        [(42, 268), (190, 150), (372, 100), (590, 212)],
        [4, 28, 42, 34, 12, 0],
        [0.2, 0.08, -0.06, 0.02, 0.0],
        samples=100,
    )
    add_ribbon(
        scene,
        whisper_a,
        (col("#c2dcff"), col("#d4e7ff"), col("#e9f2ff"), "#f6f9ff"),
        col("#7ca9e8"),
        opacity=min(0.7, 0.30 * alpha_mul),
        lit="auto",
        shadow=(3, 6, 10, 0.0),
        glow=(0.13 * glow_mul, 24, 0),
        sheen=0.22 * sheen_mul,
        crease_strength=0.42,
        edge_strength=0.68,
        tip_glint=False,
        folds=[(0.66, 0.08, 0.20, "light")],
    )

    whisper_b = RibbonGeometry(
        [(12, 672), (205, 562), (438, 604), (700, 500)],
        [5, 36, 60, 54, 30, 0],
        [0.16, 0.06, -0.10, -0.02, 0.0],
        samples=110,
    )
    add_ribbon(
        scene,
        whisper_b,
        (col("#8dc4ff"), col("#9ecfff"), col("#c2e1ff"), col("#e9f4ff")),
        col("#6a9ce2"),
        opacity=min(0.75, 0.38 * alpha_mul),
        lit="auto",
        shadow=(4, 8, 12, 0.04 * shadow_mul),
        glow=(0.12 * glow_mul, 28, 0),
        sheen=0.28 * sheen_mul,
        crease_strength=0.52,
        edge_strength=0.75,
        tip_glint=False,
        folds=[(0.63, -0.08, 0.20, "deep")],
    )

    # ---- Back petals ------------------------------------------------------
    # The bloom fans asymmetrically around the core (692, 394). Its petals use
    # gentle single-arc spines so both silhouette edges stay smooth and full.
    ne_blush = RibbonGeometry(
        [(702, 382), (798, 264), (962, 74), (1110, 96)],
        [10, 64, 96, 88, 60, 0],
        [0.22, 0.17, 0.06, -0.10, -0.16, 0.0],
    )
    add_ribbon(
        scene,
        ne_blush,
        (col("#ff819f"), col("#ff9ab4"), col("#ffbcd4"), col("#ffe4ef")),
        col("#cf5d89"),
        opacity=a(0.64),
        shadow=(7, 12, 15, 0.13 * shadow_mul),
        glow=(0.22 * glow_mul, 26),
        sheen=0.44 * sheen_mul,
        folds=[(0.57, -0.10, 0.34, "deep")],
    )

    nw_up = RibbonGeometry(
        [(692, 388), (608, 272), (496, 146), (430, 42)],
        [11, 64, 94, 84, 52, 0],
        [0.24, 0.16, 0.02, -0.12, -0.18, 0.0],
    )
    add_ribbon(
        scene,
        nw_up,
        (col("#5083f0"), col("#68a0ff"), col("#96c3ff"), col("#d8eaff")),
        col("#4a6cc4"),
        opacity=a(0.67),
        shadow=(8, 13, 15, 0.14 * shadow_mul),
        glow=(0.23 * glow_mul, 26),
        sheen=0.49 * sheen_mul,
        folds=[(0.58, 0.11, 0.36, "deep")],
    )

    north_up = RibbonGeometry(
        [(698, 386), (652, 270), (704, 72), (902, 24)],
        [11, 62, 92, 84, 52, 0],
        [-0.22, -0.15, -0.02, 0.11, 0.17, 0.0],
    )
    add_ribbon(
        scene,
        north_up,
        (col("#5968ef"), col("#7884ff"), col("#a3b5ff"), col("#e0e8ff")),
        col("#4f55b5"),
        opacity=a(0.69),
        shadow=(8, 13, 15, 0.14 * shadow_mul),
        glow=(0.23 * glow_mul, 25),
        sheen=0.48 * sheen_mul,
        folds=[(0.60, -0.11, 0.36, "deep")],
    )

    south_sky = RibbonGeometry(
        [(690, 399), (646, 530), (472, 606), (292, 662)],
        [10, 56, 88, 78, 46, 0],
        [0.22, 0.15, 0.02, -0.12, -0.06, 0.0],
    )
    add_ribbon(
        scene,
        south_sky,
        (col("#4f88f2"), col("#62a9ff"), col("#90c7ff"), col("#d7ebff")),
        col("#4a74c0"),
        opacity=a(0.60),
        shadow=(5, 12, 15, 0.13 * shadow_mul),
        glow=(0.20 * glow_mul, 25),
        sheen=0.45 * sheen_mul,
        folds=[(0.57, 0.10, 0.35, "light")],
    )

    se_violet = RibbonGeometry(
        [(700, 398), (754, 494), (824, 624), (906, 806)],
        [12, 66, 96, 88, 56, 0],
        [-0.22, -0.16, -0.02, 0.12, 0.18, 0.0],
    )
    add_ribbon(
        scene,
        se_violet,
        (col("#5b54ee"), col("#735dff"), col("#9a85ff"), col("#d9d1ff")),
        col("#4e40b3"),
        opacity=a(0.71),
        shadow=(8, 13, 16, 0.15 * shadow_mul),
        glow=(0.25 * glow_mul, 27),
        sheen=0.48 * sheen_mul,
        folds=[(0.64, 0.11, 0.31, "light")],
    )

    # ---- Mid layer: warm accent and horizontal wing -----------------------
    coral_peek = RibbonGeometry(
        [(700, 402), (748, 492), (864, 588), (1010, 520)],
        [9, 46, 68, 60, 34, 0],
        [0.20, 0.13, 0.01, -0.12, -0.10, 0.0],
    )
    add_ribbon(
        scene,
        coral_peek,
        (col("#ff7698"), col("#ff8baa"), col("#ffafc7"), col("#ffe1ed")),
        col("#c95680"),
        opacity=a(0.67),
        shadow=(5, 10, 12, 0.12 * shadow_mul),
        glow=(0.19 * glow_mul, 22),
        sheen=0.40 * sheen_mul,
        folds=[(0.61, -0.08, 0.28, "deep")],
    )

    east_wing = RibbonGeometry(
        [(696, 389), (786, 392), (956, 408), (1104, 574)],
        [12, 66, 94, 86, 54, 0],
        [-0.24, -0.16, -0.03, 0.12, 0.20, 0.0],
    )
    add_ribbon(
        scene,
        east_wing,
        (col("#4b79ed"), col("#5f93ff"), col("#6fb9ff"), col("#c4e5ff")),
        col("#4568c2"),
        opacity=a(0.73),
        shadow=(7, 14, 15, 0.16 * shadow_mul),
        glow=(0.25 * glow_mul, 24),
        sheen=0.52 * sheen_mul,
        folds=[(0.60, -0.13, 0.38, "deep")],
    )

    # ---- Front petals forming the luminous heart --------------------------
    west_inner = RibbonGeometry(
        [(688, 398), (614, 352), (524, 308), (452, 340)],
        [8, 42, 56, 44, 0],
        [-0.16, -0.10, 0.02, 0.12, 0.0],
    )
    add_ribbon(
        scene,
        west_inner,
        (col("#587af0"), col("#72a7ff"), col("#a2c6ff"), col("#e6f1ff")),
        col("#4b66bb"),
        opacity=a(0.61),
        shadow=(5, 9, 11, 0.13 * shadow_mul),
        glow=(0.19 * glow_mul, 20),
        sheen=0.47 * sheen_mul,
        folds=[(0.56, 0.09, 0.31, "light")],
    )

    inner_violet = RibbonGeometry(
        [(698, 392), (760, 354), (824, 318), (892, 264)],
        [8, 36, 46, 38, 0],
        [0.17, 0.10, -0.02, -0.12, 0.0],
    )
    add_ribbon(
        scene,
        inner_violet,
        (col("#684cf2"), col("#7c5cff"), col("#9f8bff"), col("#ded7ff")),
        col("#503cb4"),
        opacity=a(0.75),
        shadow=(5, 9, 11, 0.14 * shadow_mul),
        glow=(0.20 * glow_mul, 20),
        sheen=0.45 * sheen_mul,
        folds=[(0.57, 0.08, 0.30, "deep")],
    )

    inner_blush = RibbonGeometry(
        [(698, 402), (654, 438), (578, 444), (518, 390)],
        [7, 32, 44, 32, 0],
        [-0.16, -0.09, 0.04, 0.12, 0.0],
    )
    add_ribbon(
        scene,
        inner_blush,
        (col("#8d72ff"), col("#b193ff"), col("#ffa1c2"), col("#ffe7f0")),
        col("#8b59b4"),
        opacity=a(0.53),
        shadow=(5, 9, 11, 0.10 * shadow_mul),
        glow=(0.16 * glow_mul, 22),
        sheen=0.36 * sheen_mul,
    )

    # Luminous knot: a few translucent wraps and a soft radial light.
    knot_grad = scene.uid("knot")
    scene.defs.append(
        f'<radialGradient id="{knot_grad}" gradientUnits="userSpaceOnUse" cx="692" cy="393" r="112">'
        f'<stop offset="0" stop-color="#ffffff" stop-opacity="{0.76 if variant != "soft" else 0.66}"/>'
        f'<stop offset="0.28" stop-color="{col("#dce9ff")}" stop-opacity="0.52"/>'
        f'<stop offset="0.62" stop-color="{col("#b8b0ff")}" stop-opacity="0.17"/>'
        f'<stop offset="1" stop-color="{col("#a9c9ff")}" stop-opacity="0"/>'
        "</radialGradient>"
    )
    b.append(f'<circle cx="692" cy="393" r="112" fill="url(#{knot_grad})"/>')
    # Two slender crossing ribbon wraps at the knot.
    wrap_a = RibbonGeometry(
        [(640, 430), (671, 395), (702, 363), (741, 339)],
        [7, 22, 25, 15, 0],
        [0.08, -0.02, -0.08, 0.0],
        samples=64,
    )
    add_ribbon(
        scene,
        wrap_a,
        (col("#6d7df6"), col("#8ca4ff"), col("#e2eaff"), col("#ffffff")),
        col("#5b65c0"),
        opacity=a(0.62),
        lit="auto",
        shadow=(3, 6, 8, 0.08 * shadow_mul),
        glow=(0.0, 1),
        sheen=0.42 * sheen_mul,
        crease_strength=0.7,
        edge_strength=0.8,
        tip_glint=True,
    )
    wrap_b = RibbonGeometry(
        [(749, 432), (715, 410), (685, 386), (650, 378)],
        [6, 18, 20, 11, 0],
        [-0.06, 0.04, 0.10, 0.0],
        samples=56,
    )
    add_ribbon(
        scene,
        wrap_b,
        (col("#e286ad"), col("#ff9db7"), col("#ffd1df"), col("#fff4f8")),
        col("#bd6288"),
        opacity=a(0.58),
        lit="auto",
        shadow=(2, 5, 7, 0.08 * shadow_mul),
        glow=(0.0, 1),
        sheen=0.36 * sheen_mul,
        crease_strength=0.6,
        edge_strength=0.72,
    )

    # Floating light motes and a couple of tiny, soft detached petals.
    for cx, cy, rx, ry, ang, colour, op, blur in (
        (846, 108, 34, 10, -33, "#ffffff", 0.44, 7),
        (966, 248, 46, 12, -55, "#f4f8ff", 0.36, 9),
        (430, 108, 18, 6, 28, "#ffffff", 0.38, 5),
        (328, 558, 23, 8, -22, "#96c7ff", 0.30, 6),
        (1018, 638, 32, 9, 25, "#ffb1cc", 0.32, 7),
        (606, 688, 17, 6, -18, "#a9beff", 0.26, 5),
        (242, 320, 12, 5, -30, "#ffffff", 0.40, 4),
        (770, 654, 8, 8, 0, "#ffffff", 0.48, 3),
        (914, 456, 6, 6, 0, "#ffffff", 0.42, 2.5),
        (575, 205, 5, 5, 0, "#ffffff", 0.46, 2.5),
        (456, 498, 4, 4, 0, "#ffffff", 0.42, 2),
    ):
        b.append(
            f'<path d="{ellipse_d(cx, cy, rx, ry, ang)}" fill="{col(colour)}" '
            f'opacity="{min(0.85, op * (0.9 + 0.16 * cloud_mul)):.3f}" '
            f'filter="url(#{scene.filter(blur)})"/>'
        )

    # Keep `grain` in scope for render_variant; it is intentionally applied after SVG.
    scene.__dict__["_grain"] = grain  # type: ignore[attr-defined]
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{HEIGHT}" '
        f'viewBox="0 0 {WIDTH} {HEIGHT}">'
        f'<defs>{"".join(scene.defs)}</defs>'
        + "".join(scene.body)
        + "</svg>"
    )


def find_chrome() -> str:
    for candidate in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser"):
        found = shutil.which(candidate)
        if found:
            return found
    raise RuntimeError("google-chrome/chromium not found; needed for SVG rasterisation")


def render_svg(svg: str, destination: Path) -> None:
    chrome = find_chrome()
    with tempfile.TemporaryDirectory(prefix="lumen-render-") as tmp:
        tmp_path = Path(tmp)
        svg_path = tmp_path / "scene.svg"
        raw_path = tmp_path / "raw.png"
        profile = tmp_path / "profile"
        svg_path.write_text(svg, encoding="utf-8")
        command = [
            chrome,
            "--headless=new",
            "--no-sandbox",
            "--disable-gpu",
            "--hide-scrollbars",
            "--disable-extensions",
            "--disable-background-networking",
            f"--user-data-dir={profile}",
            f"--force-device-scale-factor={SUPERSAMPLE}",
            f"--window-size={WIDTH},{HEIGHT}",
            f"--screenshot={raw_path}",
            svg_path.as_uri(),
        ]
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        image = Image.open(raw_path).convert("RGB")
        expected = (WIDTH * SUPERSAMPLE, HEIGHT * SUPERSAMPLE)
        if image.size != expected:
            raise RuntimeError(f"Chrome rendered {image.size}, expected {expected}")
        if SUPERSAMPLE != 1:
            image = image.resize((WIDTH, HEIGHT), Image.Resampling.LANCZOS)
        image.save(destination, format="PNG", optimize=False, compress_level=9)


def add_grain(image: Image.Image, amount: float, seed_offset: int) -> Image.Image:
    """Fine, deterministic luminance grain with a trace of chroma texture."""
    arr = np.asarray(image.convert("RGB"), dtype=np.float32)
    rng = np.random.default_rng(SEED + seed_offset)
    lum = rng.normal(0.0, amount, (HEIGHT, WIDTH, 1)).astype(np.float32)
    chroma = rng.normal(0.0, amount * 0.28, (HEIGHT, WIDTH, 3)).astype(np.float32)
    # Slightly coarser second octave gives the gradient a paper-like finish.
    coarse = rng.normal(0.0, amount * 0.28, (HEIGHT // 2, WIDTH // 2, 1)).astype(np.float32)
    coarse_img = Image.fromarray(np.clip(coarse[..., 0] * 32.0 + 128.0, 0, 255).astype(np.uint8), "L")
    coarse_up = (np.asarray(coarse_img.resize((WIDTH, HEIGHT), Image.Resampling.BICUBIC), dtype=np.float32) - 128.0) / 32.0
    arr = arr + lum + chroma + coarse_up[..., None]
    return Image.fromarray(np.clip(np.rint(arr), 0, 255).astype(np.uint8), "RGB")


def make_contact_sheet(paths: list[tuple[str, str]]) -> None:
    """Build a labelled three-up review sheet at generous thumbnail size."""
    tile_w, tile_h = 560, 420
    gap, margin, top, bottom = 26, 30, 78, 58
    width = margin * 2 + tile_w * 3 + gap * 2
    height = top + tile_h + bottom
    sheet = Image.new("RGB", (width, height), "#eef2fb")
    draw = ImageDraw.Draw(sheet)
    # Soft background wash.
    for y in range(height):
        t = y / max(1, height - 1)
        c0 = np.array(hx("#f5f7ff"), dtype=np.float32)
        c1 = np.array(hx("#f8eef8"), dtype=np.float32)
        c = c0 * (1 - t) + c1 * t
        draw.line([(0, y), (width, y)], fill=tuple(int(v) for v in c))

    def font(name: str, size: int) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
        candidates = {
            "bold": [
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/truetype/liberation2/LiberationSans-Bold.ttf",
            ],
            "regular": [
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/liberation2/LiberationSans-Regular.ttf",
            ],
            "mono": [
                "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
                "/usr/share/fonts/truetype/liberation2/LiberationMono-Regular.ttf",
            ],
        }[name]
        for candidate in candidates:
            if Path(candidate).exists():
                return ImageFont.truetype(candidate, size)
        return ImageFont.load_default()

    f_title = font("bold", 30)
    f_sub = font("regular", 15)
    f_label = font("bold", 17)
    f_meta = font("mono", 13)

    draw.text((margin, 20), "LUMEN BLOOM", font=f_title, fill=hx("#25325c"))
    draw.text(
        (margin + 274, 30),
        "wallpaper intensity review  ·  1024 × 768 RGB",
        font=f_sub,
        fill=hx("#64719b"),
    )

    labels = [
        ("PRIMARY", "lumen-bloom.png", "balanced translucency"),
        ("SOFT", "lumen-bloom-soft.png", "airier · quieter contrast"),
        ("VIVID", "lumen-bloom-vivid.png", "richer pigment · deeper folds"),
    ]
    for index, ((variant_label, filename, note), thumb_path) in enumerate(zip(labels, paths)):
        x = margin + index * (tile_w + gap)
        y = top
        # Frosted card with soft drop shadow.
        shadow = Image.new("RGBA", sheet.size, (0, 0, 0, 0))
        sd = ImageDraw.Draw(shadow)
        sd.rounded_rectangle((x + 2, y + 8, x + tile_w + 2, y + tile_h + 12), radius=22, fill=(72, 91, 143, 42))
        shadow = shadow.filter(ImageFilter.GaussianBlur(10))
        sheet = Image.alpha_composite(sheet.convert("RGBA"), shadow).convert("RGB")
        draw = ImageDraw.Draw(sheet)
        draw.rounded_rectangle((x, y, x + tile_w, y + tile_h), radius=22, fill=(255, 255, 255))
        thumb = Image.open(thumb_path).convert("RGB").resize((tile_w, tile_h), Image.Resampling.LANCZOS)
        mask = Image.new("L", (tile_w, tile_h), 0)
        ImageDraw.Draw(mask).rounded_rectangle((0, 0, tile_w - 1, tile_h - 1), radius=22, fill=255)
        sheet.paste(thumb, (x, y), mask)
        draw = ImageDraw.Draw(sheet)
        draw.rounded_rectangle((x, y, x + tile_w, y + tile_h), radius=22, outline=(255, 255, 255, 170), width=1)
        # Label row
        ly = y + tile_h + 14
        draw.text((x + 4, ly), variant_label, font=f_label, fill=hx("#26335e"))
        label_w = draw.textlength(variant_label, font=f_label)
        draw.text((x + 4 + label_w + 12, ly + 2), note, font=f_sub, fill=hx("#6a769f"))
        meta = filename
        mw = draw.textlength(meta, font=f_meta)
        draw.text((x + tile_w - mw - 4, ly + 3), meta, font=f_meta, fill=hx("#8490b5"))

    sheet.save(ROOT / "contact-sheet.png", format="PNG", optimize=False, compress_level=9)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--skip-embed",
        action="store_true",
        help="only render PNG artwork (leave existing RLE/Rust files untouched)",
    )
    args = parser.parse_args()

    # SVG source is intentionally kept as a build artefact: easy to inspect in a browser.
    variants = (
        ("lumen-bloom", "primary", 0, 1.08),
        ("lumen-bloom-soft", "soft", 1, 0.72),
        ("lumen-bloom-vivid", "vivid", 2, 1.24),
    )
    clean_primary: Image.Image | None = None
    for filename, variant, seed_offset, grain_amount in variants:
        svg = build_scene(variant)
        render_svg(svg, ROOT / f"{filename}.png")
        clean = Image.open(ROOT / f"{filename}.png").convert("RGB")
        if variant == "primary":
            clean_primary = clean.copy()
        add_grain(clean, grain_amount, seed_offset).save(ROOT / f"{filename}.png", format="PNG", compress_level=9)
        print(f"rendered {filename}.png")

    make_contact_sheet(
        [ROOT / "lumen-bloom.png", ROOT / "lumen-bloom-soft.png", ROOT / "lumen-bloom-vivid.png"]
    )
    print("rendered contact-sheet.png")
    if not args.skip_embed:
        if clean_primary is None:
            raise RuntimeError("primary render missing; cannot build framebuffer embedding")
        build_embed(clean_primary)


def encode_runs(indices: np.ndarray) -> list[tuple[int, int]]:
    """Encode a row-major palette-index stream as (index, run<=255) pairs."""
    flat = np.ascontiguousarray(indices, dtype=np.uint8).reshape(-1)
    changes = np.flatnonzero(flat[1:] != flat[:-1]) + 1
    starts = np.concatenate(([0], changes))
    ends = np.concatenate((changes, [flat.size]))
    pairs: list[tuple[int, int]] = []
    for start, end in zip(starts.tolist(), ends.tolist()):
        index = int(flat[start])
        remaining = end - start
        while remaining > 0:
            run = min(255, remaining)
            pairs.append((index, run))
            remaining -= run
    return pairs


def decode_rle_file(data: bytes) -> tuple[np.ndarray, list[tuple[int, int, int]], list[tuple[int, int]]]:
    """Independent verification decoder for the binary LMB1 container."""
    magic, width, height, palette_count = struct.unpack_from("<4sHHH", data, 0)
    if magic != b"LMB1" or width != WIDTH or height != HEIGHT:
        raise RuntimeError("bad LMB1 header")
    cursor = 10
    palette_bytes = data[cursor : cursor + palette_count * 3]
    if len(palette_bytes) != palette_count * 3:
        raise RuntimeError("truncated palette")
    palette = [
        (palette_bytes[i], palette_bytes[i + 1], palette_bytes[i + 2])
        for i in range(0, len(palette_bytes), 3)
    ]
    cursor += len(palette_bytes)
    payload = data[cursor:]
    if len(payload) % 2:
        raise RuntimeError("odd RLE payload length")
    pairs = [(payload[i], payload[i + 1]) for i in range(0, len(payload), 2)]
    pixels = np.empty(WIDTH * HEIGHT, dtype=np.uint8)
    position = 0
    for index, run in pairs:
        if run == 0 or index >= palette_count or position + run > pixels.size:
            raise RuntimeError("invalid RLE pair")
        pixels[position : position + run] = index
        position += run
    if position != pixels.size:
        raise RuntimeError(f"RLE stream decoded {position} pixels, expected {pixels.size}")
    return pixels.reshape(HEIGHT, WIDTH), palette, pairs


def build_embed(clean_primary: Image.Image) -> None:
    """Quantise the primary clean render and emit compact RLE + no_std Rust."""
    quantised = clean_primary.convert("RGB").quantize(
        colors=256,
        method=Image.Quantize.MEDIANCUT,
        dither=Image.Dither.NONE,
    )
    raw_palette = np.asarray(quantised.getpalette("RGB"), dtype=np.uint8).reshape(-1, 3)
    raw_indices = np.asarray(quantised, dtype=np.uint8)
    used = np.unique(raw_indices).tolist()
    # Stable luminance ordering makes the palette table pleasant to inspect.
    entries = []
    for old_index in used:
        colour = tuple(int(v) for v in raw_palette[old_index])
        luminance = 0.2126 * colour[0] + 0.7152 * colour[1] + 0.0722 * colour[2]
        entries.append((luminance, colour, int(old_index)))
    entries.sort(key=lambda item: (item[0], item[1]))
    remap = np.zeros(256, dtype=np.uint8)
    palette: list[tuple[int, int, int]] = []
    for new_index, (_, colour, old_index) in enumerate(entries):
        remap[old_index] = new_index
        palette.append(colour)
    indices = remap[raw_indices]
    pairs = encode_runs(indices)

    # Verify the encoder before emitting either representation.
    decoded_flat = np.empty(WIDTH * HEIGHT, dtype=np.uint8)
    cursor = 0
    for index, run in pairs:
        decoded_flat[cursor : cursor + run] = index
        cursor += run
    if cursor != decoded_flat.size or not np.array_equal(decoded_flat.reshape(HEIGHT, WIDTH), indices):
        raise RuntimeError("internal RLE verification failed")

    reconstructed = np.asarray(palette, dtype=np.float32)[indices]
    clean_rgb = np.asarray(clean_primary.convert("RGB"), dtype=np.float32)
    final_rgb = np.asarray(Image.open(ROOT / "lumen-bloom.png").convert("RGB"), dtype=np.float32)
    mse_clean = float(np.mean((clean_rgb - reconstructed) ** 2))
    mse_final = float(np.mean((final_rgb - reconstructed) ** 2))
    psnr_clean = 10.0 * math.log10((255.0**2) / mse_clean) if mse_clean else 99.0
    psnr_final = 10.0 * math.log10((255.0**2) / mse_final) if mse_final else 99.0

    palette_count = len(palette)
    header = struct.pack("<4sHHH", b"LMB1", WIDTH, HEIGHT, palette_count)
    palette_bytes = bytes(channel for colour in palette for channel in colour)
    payload = bytes(value for pair in pairs for value in pair)
    rle_blob = header + palette_bytes + payload
    rle_path = ROOT / "lumen-bloom.rle"
    rle_path.write_bytes(rle_blob)

    # Round-trip the actual on-disk container.
    decoded_pixels, decoded_palette, decoded_pairs = decode_rle_file(rle_path.read_bytes())
    if decoded_palette != palette or decoded_pairs != pairs or not np.array_equal(decoded_pixels, indices):
        raise RuntimeError("on-disk RLE round-trip failed")

    palette_lines = []
    for i in range(0, palette_count, 4):
        chunk = palette[i : i + 4]
        palette_lines.append("    " + " ".join(f"[{r:3d}, {g:3d}, {b:3d}]," for r, g, b in chunk))
    pair_lines = []
    for i in range(0, len(pairs), 6):
        chunk = pairs[i : i + 6]
        pair_lines.append("    " + " ".join(f"({index},{run})," for index, run in chunk))

    rust = f"""// Lumen Bloom wallpaper — generated by generate_lumen.py; do not edit by hand.
// 1024 x 768, {palette_count}-entry RGB palette, row-major palette-indexed RLE.
// Each RLE pair is (palette_index, run_length), with run_length in 1..=255.
// A run may continue across a scanline boundary. Integer-only, no external crates.

pub const WIDTH: usize = {WIDTH};
pub const HEIGHT: usize = {HEIGHT};
pub const PALETTE_COUNT: usize = {palette_count};
pub const RLE_PAIRS: usize = {len(pairs)};

pub const PALETTE: [[u8; 3]; PALETTE_COUNT] = [
{chr(10).join(palette_lines)}
];

pub const RLE: &[(u8, u8)] = &[
{chr(10).join(pair_lines)}
];

/// Call `put_pixel(x, y, r, g, b)` for every pixel in row-major order.
/// The callback receives final sRGB bytes; no floating point is used.
pub fn draw_rgb<F>(mut put_pixel: F)
where
    F: FnMut(usize, usize, u8, u8, u8),
{{
    let mut x = 0usize;
    let mut y = 0usize;
    for &(index, run) in RLE {{
        let colour = PALETTE[index as usize];
        for _ in 0..run {{
            put_pixel(x, y, colour[0], colour[1], colour[2]);
            x += 1;
            if x == WIDTH {{
                x = 0;
                y += 1;
            }}
        }}
    }}
    debug_assert_eq!(x, 0);
    debug_assert_eq!(y, HEIGHT);
}}

/// Blit directly to a little-endian XRGB8888/BGRX framebuffer.
/// In memory each 32-bit word is `[B, G, R, X]` with X set to `0xFF`.
/// Rows are separated by `stride` u32 words; the visible width is 1024.
pub fn draw_bgrx(framebuffer: &mut [u32], stride: usize) {{
    assert!(stride >= WIDTH);
    assert!(framebuffer.len() >= stride.saturating_mul(HEIGHT));
    let mut x = 0usize;
    let mut row = 0usize;
    for &(index, run) in RLE {{
        let c = PALETTE[index as usize];
        let word = 0xFF00_0000u32
            | ((c[0] as u32) << 16)
            | ((c[1] as u32) << 8)
            | (c[2] as u32);
        for _ in 0..run {{
            framebuffer[row + x] = word;
            x += 1;
            if x == WIDTH {{
                x = 0;
                row += stride;
            }}
        }}
    }}
    debug_assert_eq!(x, 0);
    debug_assert_eq!(row, stride * HEIGHT);
}}
"""
    rust_path = ROOT / "lumen_wallpaper.rs"
    rust_path.write_text(rust, encoding="utf-8", newline="\n")

    payload_bytes = len(payload)
    container_bytes = len(rle_blob)
    raw_rgb24 = WIDTH * HEIGHT * 3
    raw_bgrx32 = WIDTH * HEIGHT * 4
    raw_indexed8 = WIDTH * HEIGHT
    rgb565 = WIDTH * HEIGHT * 2
    print(
        "embed: "
        f"palette={palette_count}, pairs={len(pairs)}, payload={payload_bytes} B, "
        f"container={container_bytes} B, rust={rust_path.stat().st_size} B, "
        f"raw_rgb24={raw_rgb24} B, raw_indexed8={raw_indexed8} B, rgb565_bytes={rgb565} B, "
        f"bgrx32={raw_bgrx32} B, psnr_clean={psnr_clean:.2f} dB, psnr_final={psnr_final:.2f} dB"
    )
    print(f"rle_sha256={hashlib.sha256(rle_blob).hexdigest()}")


if __name__ == "__main__":
    main()
