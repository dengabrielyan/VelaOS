#!/usr/bin/env python3
"""Программные пиксельные проверки скриншотов browser_e2e.mjs (Pillow).

Запуск в фазе проверки: python3 ui-lab/taskbar/tests/check_pixels.py <artifacts-dir>
Скрипт только читает PNG; никаких данных проекта не изменяет.
"""

from __future__ import annotations

import itertools
import json
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageStat

IDS = ('01', '02', '03', '04', '05', '06', '07', '08', '09', '10')


def changed_pixels(a: Image.Image, b: Image.Image, threshold: int = 12) -> int:
    """Число пикселей, где хотя бы один канал отличается больше threshold."""
    if a.size != b.size:
        b = b.resize(a.size, Image.Resampling.LANCZOS)
    diff = ImageChops.difference(a.convert('RGB'), b.convert('RGB'))
    r, g, bch = diff.split()
    maximum = ImageChops.lighter(ImageChops.lighter(r, g), bch)
    hist = maximum.histogram()
    return sum(hist[threshold + 1:])


def open_image(path: Path, errors: list[str], require_size: tuple[int, int] | None = None) -> Image.Image | None:
    if not path.is_file():
        errors.append(f'нет файла {path.name}')
        return None
    try:
        image = Image.open(path).convert('RGB')
        image.load()
    except Exception as exc:  # noqa: BLE001
        errors.append(f'{path.name}: не читается как PNG ({exc})')
        return None
    if require_size and image.size != require_size:
        errors.append(f'{path.name}: размер {image.size}, ожидался {require_size}')
        return None
    return image


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print('Использование: check_pixels.py <artifacts-dir>', file=sys.stderr)
        return 2
    art = Path(argv[1])
    errors: list[str] = []
    notes: list[str] = []
    previews: dict[str, Image.Image] = {}
    scenes: dict[str, Image.Image] = {}
    for design_id in IDS:
        image = open_image(art / ('preview-' + design_id + '.png'), errors)
        if image is None:
            continue
        previews[design_id] = image
        width, height = image.size
        if width < 1200 or height < 700:
            errors.append(f'preview-{design_id}: неожиданно маленький скриншот {image.size}')
        stat = ImageStat.Stat(image.resize((160, 100)))
        spread = max(stat.stddev)
        if spread < 8:
            errors.append(f'preview-{design_id}: изображение почти однотонное (stddev={spread:.1f})')
        notes.append(f'preview-{design_id}: {width}×{height}, stddev max={spread:.1f}')
        scene = open_image(art / ('scene-' + design_id + '.png'), errors)
        if scene is not None:
            scenes[design_id] = scene
            if scene.width < 600 or scene.height < 300:
                errors.append(f'scene-{design_id}: слишком маленький кадр превью {scene.size}')

    # Все 10 сцен должны заметно отличаться друг от друга: сравниваются только области превью.
    for left, right in itertools.combinations(sorted(scenes), 2):
        changed = changed_pixels(scenes[left], scenes[right], 14)
        if changed < 320:
            errors.append(f'scene-{left} и scene-{right} слишком похожи: изменено {changed} px')
        notes.append(f'различие {left}↔{right}: {changed} px')

    # Открытый «Пуск» должен занимать заметную площадь и отличаться от закрытого состояния.
    for design_id in ('03', '07', '10'):
        start = open_image(art / ('scene-start-' + design_id + '.png'), errors)
        if start is None:
            continue
        base = scenes.get(design_id)
        if base is not None:
            changed = changed_pixels(start, base, 14)
            if changed < 8_000:
                errors.append(f'scene-start-{design_id}: меню «Пуск» почти не изменило сцену ({changed} px)')
            notes.append(f'меню {design_id}: изменено {changed} px относительно закрытого превью')
        stat = ImageStat.Stat(start.resize((160, 100)))
        if max(stat.stddev) < 8:
            errors.append(f'start-{design_id}: кадр однотонный')

    compare = open_image(art / 'compare.png', errors)
    if compare is not None:
        stat = ImageStat.Stat(compare.resize((160, 100)))
        if max(stat.stddev) < 7:
            errors.append('compare.png: окно сравнения пустое/однотонное')
        notes.append(f'compare.png: {compare.size}, stddev={max(stat.stddev):.1f}')

    fullscreen = open_image(art / 'fullscreen-05.png', errors)
    if fullscreen is not None and '05' in previews:
        changed = changed_pixels(fullscreen, previews['05'], 14)
        if changed < 25_000:
            errors.append(f'fullscreen-05: полноэкранный режим слабо отличается от студии ({changed} px)')
        notes.append(f'полный экран: изменено {changed} px относительно студии')

    mix_start = open_image(art / 'mix-start.png', errors)
    if mix_start is not None:
        stat = ImageStat.Stat(mix_start.resize((160, 100)))
        if max(stat.stddev) < 8:
            errors.append('mix-start.png: пустой кадр сборки')
        notes.append(f'mix-start.png: stddev={max(stat.stddev):.1f}')
    mix_scene_start = open_image(art / 'scene-mix-start.png', errors)
    if mix_scene_start is not None and '03' in scenes:
        changed = changed_pixels(mix_scene_start, scenes['03'], 14)
        if changed < 6_000:
            errors.append(f'scene-mix-start: меню 07 в сборке почти не изменило сцену ({changed} px)')
        notes.append(f'сборка + меню 07: изменено {changed} px относительно 03')

    mix_preview = open_image(art / 'mix-preview.png', errors)
    mix_scene = open_image(art / 'scene-mix.png', errors)
    if mix_scene is not None and '03' in scenes:
        changed = changed_pixels(mix_scene, scenes['03'], 14)
        if changed < 380:
            errors.append(f'scene-mix: собранная панель визуально не отличается от чистой 03 ({changed} px)')
        notes.append(f'сборка против 03: изменено {changed} px')

    final_http = open_image(art / 'final-http.png', errors)
    if final_http is not None:
        stat = ImageStat.Stat(final_http.resize((160, 100)))
        if max(stat.stddev) < 8:
            errors.append('final-http.png: однотонный кадр')
        notes.append(f'final-http.png: stddev={max(stat.stddev):.1f}')

    mobile = open_image(art / 'mobile-390.png', errors)
    if mobile is not None:
        if mobile.width != 390:
            errors.append(f'mobile-390.png: ширина {mobile.width}, ожидалось 390')
        stat = ImageStat.Stat(mobile.resize((80, 120)))
        if max(stat.stddev) < 8:
            errors.append('mobile-390.png: однотонный кадр')
        notes.append(f'mobile-390.png: {mobile.size}, stddev={max(stat.stddev):.1f}')

    geometry_path = art / 'geometry.json'
    if geometry_path.is_file():
        try:
            geometry = json.loads(geometry_path.read_text(encoding='utf-8'))
            signatures = {json.dumps([g['left'], g['top'], g['w'], g['h'], g['radius']], sort_keys=True) for g in geometry}
            if len(geometry) != 10 or len(signatures) < 8:
                errors.append(f'geometry.json: 10 композиций должны давать минимум 8 разных геометрий, получено {len(signatures)}')
            notes.append(f'уникальных геометрий панели: {len(signatures)} из {len(geometry)}')
        except Exception as exc:  # noqa: BLE001
            errors.append(f'geometry.json: ошибка чтения ({exc})')

    for line in notes[:24]:
        print('  ' + line)
    if len(notes) > 24:
        print(f'  … ещё {len(notes) - 24} измерений')
    if errors:
        print('PIXEL CHECK FAILED:', file=sys.stderr)
        for error in errors:
            print('  - ' + error, file=sys.stderr)
        return 1
    print(f'PIXEL CHECK OK: {len(previews)} preview, 3 start, compare, fullscreen, mix, final, mobile')
    return 0


if __name__ == '__main__':
    raise SystemExit(main(sys.argv))
