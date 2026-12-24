#!/usr/bin/env python3
"""Локальный сервер конструктора панели RustOS.

Только стандартная библиотека Python. Слушает исключительно 127.0.0.1,
раздаёт только файлы конструктора и сохраняет валидированный feedback.json
в ui-lab/taskbar/ с ревизиями, ETag-защитой и резервными копиями.
"""

from __future__ import annotations

import argparse
import copy
import errno
import hashlib
import json
import os
import sys
import tempfile
import threading
from datetime import datetime, timezone
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

SERVICE_NAME = 'rustos-taskbar-feedback'
SCHEMA = 'rustos.taskbar.feedback'
VERSION = 1
MAX_COMMENT = 4000
MAX_BODY = 262_144
MAX_STATIC = 8 * 1024 * 1024
MAX_BACKUPS = 20
DESIGN_IDS = ('01', '02', '03', '04', '05', '06', '07', '08', '09', '10')
DESIGN_SET = set(DESIGN_IDS)
MIX_KEYS = ('base', 'start', 'tasks', 'tray')
MIX_KEY_SET = set(MIX_KEYS)
TOP_KEYS = {'schema', 'version', 'revision', 'updatedAt', 'savedAt', 'activeDesign', 'comments', 'favorites', 'compare', 'selection', 'mix'}
SELECTION_KEYS = {'designId', 'comment', 'confirmed', 'confirmedAt'}
MIX_KEYS_ALL = {'sources', 'comment', 'confirmed', 'confirmedAt'}

BASE_DIR = Path(__file__).resolve().parent
PROJECT_ROOT = BASE_DIR.parents[1]
FEEDBACK_PATH = BASE_DIR / 'feedback.json'
BACKUP_DIR = BASE_DIR / 'feedback.backups'
WALLPAPER_PATH = PROJECT_ROOT / 'gui' / 'art' / 'tide.png'
FEEDBACK_REL = 'ui-lab/taskbar/feedback.json'
BACKUP_REL = 'ui-lab/taskbar/feedback.backups/'

STATIC_FILES = {
    '/': (BASE_DIR / 'index.html', 'text/html; charset=utf-8'),
    '/index.html': (BASE_DIR / 'index.html', 'text/html; charset=utf-8'),
    '/styles.css': (BASE_DIR / 'styles.css', 'text/css; charset=utf-8'),
    '/taskbars.css': (BASE_DIR / 'taskbars.css', 'text/css; charset=utf-8'),
    '/app.js': (BASE_DIR / 'app.js', 'text/javascript; charset=utf-8'),
    '/wallpaper/tide.png': (WALLPAPER_PATH, 'image/png'),
    '/gui/art/tide.png': (WALLPAPER_PATH, 'image/png'),
}

SECURITY_HEADERS = (
    ('X-Content-Type-Options', 'nosniff'),
    ('Referrer-Policy', 'no-referrer'),
    ('X-Frame-Options', 'DENY'),
    ('Cross-Origin-Resource-Policy', 'same-origin'),
    ('Cross-Origin-Opener-Policy', 'same-origin'),
    ('Permissions-Policy', 'camera=(), microphone=(), geolocation=()'),
)

HTML_CSP = (
    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; "
    "img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; object-src 'none'; "
    "base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
)

STORE_LOCK = threading.RLock()


class ValidationError(ValueError):
    """Понятная ошибка схемы JSON."""

    def __init__(self, errors: list[str]):
        super().__init__(errors[0] if errors else 'Некорректный JSON')
        self.errors = errors


def utc_now_text() -> str:
    return datetime.now(timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def clean_text(value: Any, field: str, errors: list[str], max_len: int = MAX_COMMENT) -> str:
    if not isinstance(value, str):
        errors.append(field + ': ожидается строка')
        return ''
    if len(value) > max_len:
        errors.append(field + f': больше {max_len} символов')
    for ch in value:
        code = ord(ch)
        if code < 32 and ch not in '\n\t\r':
            errors.append(field + ': управляющий символ U+' + format(code, '04X'))
            break
    return value


def clean_time(value: Any, field: str, errors: list[str]) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str) or not value or len(value) > 40:
        errors.append(field + ': ожидается дата ISO или null')
        return None
    probe = value[:-1] + '+00:00' if value.endswith('Z') else value
    try:
        dt = datetime.fromisoformat(probe)
    except ValueError:
        errors.append(field + ': некорректная дата ISO')
        return None
    if dt.tzinfo is None:
        errors.append(field + ': дата должна содержать часовой пояс')
        return None
    return value


def clean_id_list(raw: Any, field: str, max_items: int, errors: list[str]) -> list[str]:
    if not isinstance(raw, list):
        errors.append(field + ': ожидается массив')
        return []
    out: list[str] = []
    seen: set[str] = set()
    for item in raw:
        if not isinstance(item, str) or item not in DESIGN_SET:
            errors.append(field + ': неизвестный идентификатор композиции')
            continue
        if item in seen:
            errors.append(field + ': повтор идентификатора')
            continue
        seen.add(item)
        out.append(item)
    if len(out) > max_items:
        errors.append(field + f': не более {max_items} элементов')
    return out


def validate_feedback(raw: Any) -> dict[str, Any]:
    """Строгая проверка и канонизация объекта правок. Бросает ValidationError."""
    errors: list[str] = []
    if not isinstance(raw, dict):
        raise ValidationError(['Корень feedback должен быть объектом'])
    unknown = sorted(set(raw.keys()) - TOP_KEYS)
    if unknown:
        errors.append('Лишние поля: ' + ', '.join(str(x)[:40] for x in unknown[:6]))
    if raw.get('schema') != SCHEMA:
        errors.append('schema: ожидается ' + SCHEMA)
    if raw.get('version') != VERSION or isinstance(raw.get('version'), bool):
        errors.append('version: ожидается ' + str(VERSION))
    revision = raw.get('revision', 0)
    if not is_int(revision) or revision < 0 or revision > 1_000_000_000:
        errors.append('revision: ожидается целое 0..1000000000')
        revision = 0
    updated_at = clean_time(raw.get('updatedAt'), 'updatedAt', errors)
    saved_at = clean_time(raw.get('savedAt'), 'savedAt', errors)
    active = raw.get('activeDesign')
    if not isinstance(active, str) or active not in DESIGN_SET:
        errors.append('activeDesign: неизвестный идентификатор')
        active = '01'

    comments_raw = raw.get('comments')
    comments: dict[str, str] = {key: '' for key in DESIGN_IDS}
    if not isinstance(comments_raw, dict):
        errors.append('comments: ожидается объект с ключами 01–10')
    else:
        extras = sorted(set(comments_raw.keys()) - DESIGN_SET)
        if extras:
            errors.append('comments: лишние ключи')
        for key in DESIGN_IDS:
            if key in comments_raw:
                comments[key] = clean_text(comments_raw[key], 'comments.' + key, errors)
            else:
                errors.append('comments.' + key + ': отсутствует комментарий')

    favorites = clean_id_list(raw.get('favorites'), 'favorites', 10, errors)
    compare = clean_id_list(raw.get('compare'), 'compare', 4, errors)

    selection = raw.get('selection')
    sel_out: dict[str, Any] = {'designId': None, 'comment': '', 'confirmed': False, 'confirmedAt': None}
    if not isinstance(selection, dict):
        errors.append('selection: ожидается объект')
    else:
        extra = sorted(set(selection.keys()) - SELECTION_KEYS)
        if extra:
            errors.append('selection: лишние поля')
        design_id = selection.get('designId')
        if design_id is None:
            sel_out['designId'] = None
        elif isinstance(design_id, str) and design_id in DESIGN_SET:
            sel_out['designId'] = design_id
        else:
            errors.append('selection.designId: неизвестный идентификатор')
        sel_out['comment'] = clean_text(selection.get('comment', ''), 'selection.comment', errors)
        confirmed = selection.get('confirmed')
        if not isinstance(confirmed, bool):
            errors.append('selection.confirmed: ожидается boolean')
        else:
            sel_out['confirmed'] = confirmed
        confirmed_at = clean_time(selection.get('confirmedAt'), 'selection.confirmedAt', errors)
        if sel_out['confirmed']:
            if not sel_out['designId']:
                errors.append('selection: подтверждение без выбранного варианта')
            if not confirmed_at:
                errors.append('selection.confirmedAt: обязательно при подтверждении')
            sel_out['confirmedAt'] = confirmed_at
        elif confirmed_at is not None:
            errors.append('selection.confirmedAt: должно быть null без подтверждения')

    mix = raw.get('mix')
    mix_out: dict[str, Any] = {
        'sources': {key: None for key in MIX_KEYS}, 'comment': '', 'confirmed': False, 'confirmedAt': None
    }
    if not isinstance(mix, dict):
        errors.append('mix: ожидается объект')
    else:
        extra = sorted(set(mix.keys()) - MIX_KEYS_ALL)
        if extra:
            errors.append('mix: лишние поля')
        sources = mix.get('sources')
        if not isinstance(sources, dict):
            errors.append('mix.sources: ожидается объект')
        else:
            extra = sorted(set(sources.keys()) - MIX_KEY_SET)
            if extra:
                errors.append('mix.sources: лишние поля')
            for key in MIX_KEYS:
                value = sources.get(key)
                if value is None:
                    mix_out['sources'][key] = None
                elif isinstance(value, str) and value in DESIGN_SET:
                    mix_out['sources'][key] = value
                else:
                    errors.append('mix.sources.' + key + ': неизвестный идентификатор')
        mix_out['comment'] = clean_text(mix.get('comment', ''), 'mix.comment', errors)
        confirmed = mix.get('confirmed')
        if not isinstance(confirmed, bool):
            errors.append('mix.confirmed: ожидается boolean')
        else:
            mix_out['confirmed'] = confirmed
        confirmed_at = clean_time(mix.get('confirmedAt'), 'mix.confirmedAt', errors)
        if mix_out['confirmed']:
            ids = [mix_out['sources'][key] for key in MIX_KEYS]
            if any(value is None for value in ids):
                errors.append('mix: для подтверждения заполните все четыре источника')
            elif len(set(ids)) < 3:
                errors.append('mix: нужны минимум 3 разные композиции')
            if not confirmed_at:
                errors.append('mix.confirmedAt: обязательно при подтверждении')
            mix_out['confirmedAt'] = confirmed_at
        elif confirmed_at is not None:
            errors.append('mix.confirmedAt: должно быть null без подтверждения')

    if errors:
        raise ValidationError(errors)
    return {
        'schema': SCHEMA,
        'version': VERSION,
        'revision': revision,
        'updatedAt': updated_at,
        'savedAt': saved_at,
        'activeDesign': active,
        'comments': comments,
        'favorites': favorites,
        'compare': compare,
        'selection': sel_out,
        'mix': mix_out,
    }


def _reject_constant(value: str) -> None:
    raise ValueError('Недопустимая JSON-константа: ' + value)


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for key, value in pairs:
        if key in out:
            raise ValueError('Повтор ключа JSON: ' + key[:40])
        out[key] = value
    return out


def strict_json_loads(raw: bytes | str) -> Any:
    text = raw.decode('utf-8', errors='strict') if isinstance(raw, bytes) else raw
    return json.loads(text, parse_constant=_reject_constant, object_pairs_hook=_unique_object)


def canonical_json(data: Any) -> bytes:
    return (json.dumps(data, ensure_ascii=False, allow_nan=False, indent=2) + '\n').encode('utf-8')


def sha256_hex(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def current_feedback() -> dict[str, Any]:
    """Прочитать feedback.json без изменения. Вызывать под STORE_LOCK."""
    result: dict[str, Any] = {
        'exists': False, 'raw': None, 'etag': 'none', 'revision': 0, 'feedback': None,
        'corrupt': False, 'errors': [], 'unsafe': False
    }
    if FEEDBACK_PATH.is_symlink():
        result.update(exists=True, corrupt=True, unsafe=True, errors=['feedback.json является символической ссылкой'])
        return result
    if not FEEDBACK_PATH.exists():
        return result
    if not FEEDBACK_PATH.is_file():
        result.update(exists=True, corrupt=True, errors=['feedback.json не является обычным файлом'])
        return result
    try:
        raw = FEEDBACK_PATH.read_bytes()
    except OSError as exc:
        result.update(exists=True, corrupt=True, errors=['Не удалось прочитать файл: ' + exc.__class__.__name__])
        return result
    result.update(exists=True, raw=raw, etag=sha256_hex(raw))
    if len(raw) > MAX_BODY * 2:
        result.update(corrupt=True, errors=['Файл слишком велик'])
        return result
    try:
        parsed = strict_json_loads(raw)
        checked = validate_feedback(parsed)
    except (UnicodeDecodeError, ValueError, ValidationError) as exc:
        errors = exc.errors if isinstance(exc, ValidationError) else [str(exc)]
        result.update(corrupt=True, errors=errors[:8])
        return result
    result.update(revision=checked['revision'], feedback=checked, errors=[])
    return result


class StoreError(Exception):
    def __init__(self, status: int, code: str, message: str, current: dict[str, Any] | None = None):
        super().__init__(message)
        self.status = status
        self.code = code
        self.message = message
        self.current = current


def current_public(cur: dict[str, Any]) -> dict[str, Any]:
    return {
        'exists': bool(cur.get('exists')),
        'revision': int(cur.get('revision') or 0),
        'etag': cur.get('etag') or 'none',
        'feedback': None if cur.get('corrupt') else cur.get('feedback'),
    }


def write_backup(raw: bytes | None, revision: int, etag: str) -> str | None:
    """Сохранить точную копию прежнего файла; вызывать под STORE_LOCK."""
    if raw is None:
        return None
    if BACKUP_DIR.is_symlink():
        raise RuntimeError('backup_dir_is_symlink')
    BACKUP_DIR.mkdir(mode=0o700, exist_ok=True)
    if not BACKUP_DIR.is_dir():
        raise RuntimeError('backup_dir_not_directory')
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
    prefix = 'feedback-' + stamp + '-r' + str(int(revision or 0)) + '-' + str(etag or 'none')[:8]
    for counter in range(100):
        name = prefix + ('' if counter == 0 else '-' + str(counter)) + '.json'
        path = BACKUP_DIR / name
        try:
            fd = os.open(str(path), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except FileExistsError:
            continue
        try:
            with os.fdopen(fd, 'wb') as handle:
                handle.write(raw)
                handle.flush()
                os.fsync(handle.fileno())
        except BaseException:
            try:
                path.unlink()
            except OSError:
                pass
            raise
        return name
    raise RuntimeError('backup_name_collision')


def prune_backups() -> None:
    try:
        files = [p for p in BACKUP_DIR.iterdir() if p.is_file() and not p.is_symlink() and p.name.startswith('feedback-') and p.name.endswith('.json')]
        files.sort(key=lambda p: p.name, reverse=True)
        for old in files[MAX_BACKUPS:]:
            try:
                old.unlink()
            except OSError:
                pass
    except OSError:
        pass


def atomic_write_feedback(data: dict[str, Any]) -> bytes:
    payload = canonical_json(data)
    if FEEDBACK_PATH.is_symlink():
        raise RuntimeError('feedback_path_is_symlink')
    fd, temp_name = tempfile.mkstemp(prefix='.feedback-', suffix='.tmp', dir=str(BASE_DIR))
    temp_path = Path(temp_name)
    try:
        with os.fdopen(fd, 'wb') as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        try:
            os.chmod(temp_path, 0o644)
        except OSError:
            pass
        os.replace(temp_path, FEEDBACK_PATH)
        try:
            dir_fd = os.open(str(BASE_DIR), os.O_RDONLY | getattr(os, 'O_DIRECTORY', 0))
            try:
                os.fsync(dir_fd)
            finally:
                os.close(dir_fd)
        except OSError:
            pass
    except BaseException:
        try:
            temp_path.unlink()
        except OSError:
            pass
        raise
    return payload


def save_feedback(feedback: dict[str, Any], base_etag: str, force: bool) -> tuple[dict[str, Any], str, str, str | None]:
    """Проверить ревизию, сделать резервную копию и атомарно записать файл."""
    with STORE_LOCK:
        cur = current_feedback()
        if cur['unsafe']:
            raise StoreError(409, 'unsafe_path', 'feedback.json является символической ссылкой; запись запрещена.', current_public(cur))
        if cur['corrupt'] and not force:
            raise StoreError(422, 'corrupt', 'Существующий feedback.json повреждён; явно разрешите перезапись с резервной копией.', current_public(cur))
        if not force and base_etag != cur['etag']:
            raise StoreError(409, 'conflict', 'Файл feedback.json уже изменён другой ревизией.', current_public(cur))

        # Внешний агент мог переписать файл, пока шла валидация запроса.
        latest = current_feedback()
        if latest['etag'] != cur['etag']:
            if latest['unsafe']:
                raise StoreError(409, 'unsafe_path', 'feedback.json является символической ссылкой; запись запрещена.', current_public(latest))
            if latest['corrupt'] and not force:
                raise StoreError(422, 'corrupt', 'Существующий feedback.json повреждён; запись отклонена.', current_public(latest))
            if not force:
                raise StoreError(409, 'conflict', 'Файл feedback.json изменился во время сохранения.', current_public(latest))
            cur = latest

        # Каждая заменяющая запись сначала сохраняет точную копию прежнего файла.
        backup_name: str | None = None
        if cur['exists'] and cur['raw'] is None:
            raise StoreError(409, 'unreadable', 'Существующий feedback.json не удалось прочитать для резервной копии; запись отменена.', current_public(cur))
        if cur['exists'] and cur['raw'] is not None:
            backup_name = write_backup(cur['raw'], cur['revision'], cur['etag'])

        new_revision = (cur['revision'] if cur['exists'] and not cur['corrupt'] and cur['raw'] is not None else 0) + 1
        saved_at = utc_now_text()
        out = copy.deepcopy(feedback)
        out['revision'] = new_revision
        out['savedAt'] = saved_at
        if not out.get('updatedAt'):
            out['updatedAt'] = saved_at
        out = validate_feedback(out)
        payload = atomic_write_feedback(out)
        prune_backups()
        return out, sha256_hex(payload), saved_at, backup_name


def validate_put_envelope(raw: Any) -> tuple[dict[str, Any], str, bool]:
    if not isinstance(raw, dict):
        raise ValidationError(['Тело запроса должно быть JSON-объектом'])
    errors: list[str] = []
    extra = sorted(set(raw.keys()) - {'baseEtag', 'force', 'feedback'})
    if extra:
        errors.append('Лишние поля запроса: ' + ', '.join(str(x)[:40] for x in extra[:6]))
    base_etag = raw.get('baseEtag')
    if not isinstance(base_etag, str) or not base_etag or len(base_etag) > 128:
        errors.append('baseEtag: ожидается строка ETag или "none"')
        base_etag = 'none'
    force = raw.get('force', False)
    if not isinstance(force, bool):
        errors.append('force: ожидается boolean')
        force = False
    if errors:
        raise ValidationError(errors)
    if 'feedback' not in raw:
        raise ValidationError(['feedback: обязательное поле'])
    return validate_feedback(raw['feedback']), base_etag, force


class TaskbarHandler(BaseHTTPRequestHandler):
    server_version = 'RustOSTaskbarLab/1.0'
    sys_version = ''
    protocol_version = 'HTTP/1.1'
    timeout = 15

    def log_message(self, fmt: str, *args: Any) -> None:
        stamp = datetime.now().strftime('%H:%M:%S')
        try:
            text = fmt % args
        except Exception:
            text = 'request'
        text = ''.join(ch if (32 <= ord(ch) < 127) or ord(ch) >= 160 else ' ' for ch in text)
        sys.stderr.write('[' + stamp + '] ' + text[:240] + '\n')
        sys.stderr.flush()

    def _send_bytes(self, status: int, body: bytes, content_type: str, cache: str = 'no-store', csp: bool = False) -> None:
        self.send_response(status)
        self.send_header('Content-Type', content_type)
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', cache)
        for name, value in SECURITY_HEADERS:
            self.send_header(name, value)
        if csp:
            self.send_header('Content-Security-Policy', HTML_CSP)
        self.end_headers()
        if self.command != 'HEAD' and body:
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

    def _send_json(self, status: int, payload: dict[str, Any]) -> None:
        body = (json.dumps(payload, ensure_ascii=False, allow_nan=False, separators=(',', ':')) + '\n').encode('utf-8')
        self._send_bytes(status, body, 'application/json; charset=utf-8')

    def _send_text(self, status: int, text: str) -> None:
        self._send_bytes(status, (text + '\n').encode('utf-8'), 'text/plain; charset=utf-8')

    def _send_api_error(self, status: int, error: str, message: str, **extra: Any) -> None:
        if self.command in ('PUT', 'POST', 'PATCH'):
            # Не оставлять непрочитанное тело запроса в keep-alive соединении.
            self.close_connection = True
        payload: dict[str, Any] = {'ok': False, 'error': error, 'message': message}
        payload.update(extra)
        self._send_json(status, payload)

    def _port_text(self) -> str:
        return str(self.server.server_port)  # type: ignore[attr-defined]

    def _allowed_origins(self) -> set[str]:
        port = self._port_text()
        return {'http://127.0.0.1:' + port, 'http://localhost:' + port}

    def _host_ok(self) -> bool:
        host = (self.headers.get('Host') or '').strip().lower()
        port = self._port_text()
        allowed = {'127.0.0.1:' + port, 'localhost:' + port, '[::1]:' + port}
        if port == '80':
            allowed.update({'127.0.0.1', 'localhost', '[::1]'})
        return host in allowed

    def _guard_request(self, mutating: bool = False) -> bool:
        if not self._host_ok():
            self._send_api_error(403, 'forbidden_host', 'Доступ разрешён только по loopback-адресу этого сервера.')
            return False
        origin = self.headers.get('Origin')
        if origin is not None and origin.strip().lower() not in self._allowed_origins():
            self._send_api_error(403, 'forbidden_origin', 'Запрос с постороннего Origin отклонён.')
            return False
        if mutating and origin is None:
            self._send_api_error(403, 'origin_required', 'Изменение файла требует Origin этого локального сервера.')
            return False
        site = (self.headers.get('Sec-Fetch-Site') or '').strip().lower()
        if site == 'cross-site':
            self._send_api_error(403, 'cross_site', 'Межсайтовые запросы к конструктору отклонены.')
            return False
        return True

    def _path_only(self) -> str | None:
        try:
            parts = urlsplit(self.path)
        except ValueError:
            return None
        if parts.scheme or parts.netloc or not parts.path.startswith('/') or len(parts.path) > 256:
            return None
        return parts.path

    def do_GET(self) -> None:  # noqa: N802
        if not self._guard_request(False):
            return
        path = self._path_only()
        if path is None:
            self._send_api_error(400, 'bad_request', 'Некорректный путь запроса.')
            return
        try:
            if path == '/api/feedback':
                self._handle_feedback_get()
            elif path == '/api/health':
                self._handle_health()
            elif path == '/favicon.ico':
                self._send_bytes(204, b'', 'image/x-icon')
            elif path in STATIC_FILES:
                file_path, content_type = STATIC_FILES[path]
                self._serve_static(file_path, content_type)
            else:
                if path.startswith('/api/'):
                    self._send_api_error(404, 'not_found', 'Неизвестный метод API.')
                else:
                    self._send_text(404, 'Не найдено. Доступны только файлы конструктора панели RustOS.')
        except Exception as exc:  # noqa: BLE001
            self.log_message('GET error: %s', exc.__class__.__name__)
            self._send_api_error(500, 'server_error', 'Внутренняя ошибка локального сервера.')

    def _serve_static(self, file_path: Path, content_type: str) -> None:
        try:
            if not file_path.is_file():
                raise FileNotFoundError
            size = file_path.stat().st_size
            if size > MAX_STATIC:
                raise ValueError('static_too_large')
            data = file_path.read_bytes()
        except FileNotFoundError:
            self._send_text(404, 'Файл конструктора не найден.')
            return
        except (OSError, ValueError):
            self._send_text(500, 'Не удалось прочитать статический файл.')
            return
        is_html = content_type.startswith('text/html')
        self._send_bytes(200, data, content_type, cache='no-cache', csp=is_html)

    def _handle_health(self) -> None:
        with STORE_LOCK:
            cur = current_feedback()
        self._send_json(200, {
            'ok': True,
            'service': SERVICE_NAME,
            'bind': '127.0.0.1',
            'port': self.server.server_port,  # type: ignore[attr-defined]
            'feedbackPath': FEEDBACK_REL,
            'backupDir': BACKUP_REL,
            'exists': bool(cur['exists']),
            'valid': not bool(cur['corrupt']),
            'revision': int(cur['revision'] or 0),
            'etag': cur['etag'],
        })

    def _handle_feedback_get(self) -> None:
        with STORE_LOCK:
            cur = current_feedback()
        if cur['corrupt']:
            self._send_api_error(422, 'corrupt', 'feedback.json не прошёл проверку; требуется решение пользователя.', etag=cur['etag'], revision=int(cur['revision'] or 0), exists=True)
            return
        if not cur['exists']:
            self._send_json(200, {'ok': True, 'exists': False, 'revision': 0, 'etag': 'none', 'feedback': None, 'feedbackPath': FEEDBACK_REL})
            return
        feedback = cur['feedback']
        self._send_json(200, {
            'ok': True,
            'exists': True,
            'revision': int(cur['revision'] or 0),
            'etag': cur['etag'],
            'savedAt': feedback.get('savedAt') if isinstance(feedback, dict) else None,
            'feedbackPath': FEEDBACK_REL,
            'feedback': feedback,
        })

    def _read_body(self) -> bytes | None:
        if self.headers.get('Transfer-Encoding'):
            self._send_api_error(400, 'chunked_not_allowed', 'Передача частями не поддерживается.')
            return None
        length_text = (self.headers.get('Content-Length') or '').strip()
        if not length_text or len(length_text) > 12 or not all('0' <= ch <= '9' for ch in length_text):
            self._send_api_error(411 if not length_text else 400, 'bad_length', 'Требуется корректный Content-Length.')
            return None
        length = int(length_text, 10)
        if length <= 0:
            self._send_api_error(400, 'empty_body', 'Пустое тело запроса.')
            return None
        if length > MAX_BODY:
            self._send_api_error(413, 'too_large', f'Тело запроса больше {MAX_BODY} байт.')
            return None
        try:
            data = self.rfile.read(length)
        except OSError:
            self._send_api_error(400, 'read_failed', 'Не удалось прочитать тело запроса.')
            return None
        if len(data) != length:
            self._send_api_error(400, 'short_body', 'Тело запроса пришло не полностью.')
            return None
        return data

    def do_PUT(self) -> None:  # noqa: N802
        if not self._guard_request(True):
            return
        path = self._path_only()
        if path is None:
            self._send_api_error(400, 'bad_request', 'Некорректный путь запроса.')
            return
        if path != '/api/feedback':
            self._send_api_error(405, 'method_not_allowed', 'PUT разрешён только для /api/feedback.')
            return
        content_type = (self.headers.get('Content-Type') or '').split(';', 1)[0].strip().lower()
        if content_type != 'application/json':
            self._send_api_error(415, 'unsupported_media_type', 'Ожидается Content-Type: application/json.')
            return
        if (self.headers.get('X-RustOS-Request') or '').strip() != 'taskbar-feedback':
            self._send_api_error(403, 'missing_request_marker', 'Отсутствует обязательный заголовок X-RustOS-Request.')
            return
        body = self._read_body()
        if body is None:
            return
        try:
            raw = strict_json_loads(body)
        except (UnicodeDecodeError, ValueError):
            self._send_api_error(400, 'invalid_json', 'Тело запроса не является корректным JSON без повторов и NaN.')
            return
        try:
            feedback, base_etag, force = validate_put_envelope(raw)
        except ValidationError as exc:
            self._send_api_error(422, 'invalid_feedback', 'JSON не прошёл проверку: ' + exc.errors[0], details=exc.errors[:12])
            return
        try:
            out, etag, saved_at, backup_name = save_feedback(feedback, base_etag, force)
        except StoreError as exc:
            extra: dict[str, Any] = {}
            if exc.current is not None:
                extra['current'] = exc.current
                extra['etag'] = exc.current.get('etag')
                extra['revision'] = int(exc.current.get('revision') or 0)
            self._send_api_error(exc.status, exc.code, exc.message, **extra)
            return
        except Exception as exc:  # noqa: BLE001
            self.log_message('PUT write error: %s', exc.__class__.__name__)
            self._send_api_error(500, 'write_failed', 'Не удалось атомарно записать feedback.json; прежний файл не изменён.')
            return
        self._send_json(200, {
            'ok': True,
            'revision': int(out['revision']),
            'etag': etag,
            'savedAt': saved_at,
            'backup': backup_name,
            'feedbackPath': FEEDBACK_REL,
            'feedback': out,
        })

    def _method_not_allowed(self) -> None:
        self._send_api_error(405, 'method_not_allowed', 'Поддерживаются только GET и PUT для API конструктора.')

    do_POST = _method_not_allowed
    do_DELETE = _method_not_allowed
    do_PATCH = _method_not_allowed
    do_OPTIONS = _method_not_allowed
    do_HEAD = _method_not_allowed


class LabHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True
    request_queue_size = 16


def parse_port(text: str) -> int:
    try:
        value = int(text, 10)
    except ValueError as exc:
        raise argparse.ArgumentTypeError('порт должен быть целым числом') from exc
    if value < 1024 or value > 65535:
        raise argparse.ArgumentTypeError('порт должен быть в диапазоне 1024–65535')
    return value


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog='server.py',
        description='Локальный loopback-сервер конструктора панели RustOS. Раздаёт только файлы ui-lab/taskbar и сохраняет feedback.json.',
    )
    parser.add_argument('--port', type=parse_port, default=8765, help='TCP-порт на 127.0.0.1 (по умолчанию 8765)')
    args = parser.parse_args(argv)
    if not (BASE_DIR / 'index.html').is_file():
        sys.stderr.write('Ошибка: рядом с server.py не найден index.html.\n')
        return 2
    if not WALLPAPER_PATH.is_file():
        sys.stderr.write('Ошибка: не найден фон gui/art/tide.png относительно корня проекта.\n')
        return 2
    try:
        httpd = LabHTTPServer(('127.0.0.1', args.port), TaskbarHandler)
    except OSError as exc:
        if exc.errno == errno.EADDRINUSE:
            sys.stderr.write(f'Порт 127.0.0.1:{args.port} уже занят. Запустите с другим портом: python3 {Path(__file__).name} --port 8766\n')
        elif exc.errno == errno.EACCES:
            sys.stderr.write(f'Нет прав на прослушивание порта {args.port}. Выберите порт больше 1024.\n')
        else:
            sys.stderr.write(f'Не удалось открыть 127.0.0.1:{args.port}: {exc}\n')
        return 1
    url = 'http://127.0.0.1:' + str(args.port) + '/'
    print('RustOS · Ателье панели — локальный сервер', flush=True)
    print('URL:      ' + url, flush=True)
    print('Feedback: ' + str(FEEDBACK_PATH), flush=True)
    print('Backups:  ' + str(BACKUP_DIR) + '/', flush=True)
    print('Bind:     127.0.0.1:' + str(args.port) + ' (только loopback)', flush=True)
    print('Остановка: Ctrl+C. Файл feedback.json создаётся только после первого сохранения пользователя.', flush=True)
    try:
        httpd.serve_forever(poll_interval=0.25)
    except KeyboardInterrupt:
        print('\nСервер остановлен пользователем.', flush=True)
    finally:
        httpd.server_close()
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
