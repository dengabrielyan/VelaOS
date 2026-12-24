#!/usr/bin/env python3
"""Изолированные тесты loopback-сервера конструктора.

Запуск в фазе проверки: python3 ui-lab/taskbar/tests/test_server.py
Копия приложения создаётся во временном каталоге; настоящий feedback.json
проекта эти тесты не читают и не изменяют.
"""

from __future__ import annotations

import copy
import hashlib
import http.client
import importlib.util
import json
import shutil
import sys
import tempfile
import threading
import unittest
from pathlib import Path

LAB_DIR = Path(__file__).resolve().parent.parent
PROJECT_ROOT = LAB_DIR.parents[1]
IDS = ('01', '02', '03', '04', '05', '06', '07', '08', '09', '10')


def valid_feedback(**overrides):
    value = {
        'schema': 'rustos.taskbar.feedback',
        'version': 1,
        'revision': 0,
        'updatedAt': None,
        'savedAt': None,
        'activeDesign': '03',
        'comments': {key: ('Комментарий к ' + key if key in ('03', '07') else '') for key in IDS},
        'favorites': ['03', '10'],
        'compare': ['03', '07', '10'],
        'selection': {'designId': None, 'comment': '', 'confirmed': False, 'confirmedAt': None},
        'mix': {
            'sources': {'base': '03', 'start': '07', 'tasks': '03', 'tray': '10'},
            'comment': 'Основа 03, навигатор 07, трей 10',
            'confirmed': False,
            'confirmedAt': None,
        },
    }
    for key, val in overrides.items():
        value[key] = val
    return value


class ServerFixture(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory(prefix='rustos-taskbar-test-')
        root = Path(cls.temp.name) / 'project'
        lab = root / 'ui-lab' / 'taskbar'
        lab.mkdir(parents=True)
        for name in ('server.py', 'index.html', 'styles.css', 'taskbars.css', 'app.js'):
            shutil.copy2(LAB_DIR / name, lab / name)
        art = root / 'gui' / 'art'
        art.mkdir(parents=True)
        shutil.copy2(PROJECT_ROOT / 'gui' / 'art' / 'tide.png', art / 'tide.png')
        cls.root = root
        cls.lab = lab
        cls.feedback_path = lab / 'feedback.json'
        cls.backup_dir = lab / 'feedback.backups'
        module_name = 'taskbar_server_isolated_' + str(abs(hash(str(lab))))
        spec = importlib.util.spec_from_file_location(module_name, lab / 'server.py')
        cls.mod = importlib.util.module_from_spec(spec)
        sys.modules[module_name] = cls.mod
        spec.loader.exec_module(cls.mod)
        cls.start_http()

    @classmethod
    def start_http(cls):
        cls.httpd = cls.mod.LabHTTPServer(('127.0.0.1', 0), cls.mod.TaskbarHandler)
        cls.port = cls.httpd.server_port
        cls.thread = threading.Thread(target=cls.httpd.serve_forever, kwargs={'poll_interval': 0.05}, daemon=True)
        cls.thread.start()

    @classmethod
    def stop_http(cls):
        if getattr(cls, 'httpd', None) is not None:
            cls.httpd.shutdown()
            cls.httpd.server_close()
            cls.httpd = None

    @classmethod
    def tearDownClass(cls):
        cls.stop_http()
        cls.temp.cleanup()

    def setUp(self):
        for path in (self.feedback_path,):
            if path.exists() or path.is_symlink():
                path.unlink()
        if self.backup_dir.exists():
            shutil.rmtree(self.backup_dir)
        self.origin = f'http://127.0.0.1:{self.port}'
        self.headers = {
            'Origin': self.origin,
            'Content-Type': 'application/json',
            'X-RustOS-Request': 'taskbar-feedback',
        }

    def request(self, method, path, body=None, headers=None, host=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=5)
        hdrs = dict(headers or {})
        hdrs.setdefault('Host', host or f'127.0.0.1:{self.port}')
        if isinstance(body, str):
            body = body.encode('utf-8')
        conn.request(method, path, body=body, headers=hdrs)
        resp = conn.getresponse()
        data = resp.read()
        result = (resp.status, dict(resp.getheaders()), data)
        conn.close()
        return result

    def put_feedback(self, feedback, base_etag='none', force=False, headers=None):
        hdrs = dict(headers if headers is not None else self.headers)
        hdrs.setdefault('Content-Type', 'application/json')
        body = json.dumps({'baseEtag': base_etag, 'force': force, 'feedback': feedback}, ensure_ascii=False).encode('utf-8')
        return self.request('PUT', '/api/feedback', body=body, headers=hdrs)

    def json_body(self, data):
        return json.loads(data.decode('utf-8'))


class ValidationTests(ServerFixture):
    def test_valid_payload_normalized(self):
        checked = self.mod.validate_feedback(valid_feedback())
        self.assertEqual(checked['schema'], 'rustos.taskbar.feedback')
        self.assertEqual(set(checked['comments']), set(IDS))
        self.assertEqual(checked['compare'], ['03', '07', '10'])

    def test_rejects_bad_schema_and_unknown_fields(self):
        bad = valid_feedback()
        bad['script'] = 'alert(1)'
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(bad)
        bad = valid_feedback(schema='other')
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(bad)

    def test_rejects_overlong_comment_and_control_chars(self):
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(comments={key: ('x' * 4001 if key == '01' else '') for key in IDS}))
        comments = {key: '' for key in IDS}
        comments['02'] = 'bad' + chr(1) + 'char'
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(comments=comments))

    def test_confirmed_mix_requires_three_distinct_sources(self):
        mix = copy.deepcopy(valid_feedback()['mix'])
        mix['confirmed'] = True
        mix['confirmedAt'] = '2026-12-24T12:00:00.000Z'
        mix['sources'] = {'base': '03', 'start': '03', 'tasks': '03', 'tray': '10'}
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(mix=mix))
        mix['sources']['start'] = '07'
        checked = self.mod.validate_feedback(valid_feedback(mix=mix))
        self.assertTrue(checked['mix']['confirmed'])

    def test_confirmed_selection_requires_id_and_time(self):
        selection = {'designId': None, 'comment': '', 'confirmed': True, 'confirmedAt': '2026-12-24T12:00:00.000Z'}
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(selection=selection))
        selection = {'designId': '03', 'comment': 'Мой выбор', 'confirmed': True, 'confirmedAt': None}
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(selection=selection))
        selection['confirmedAt'] = '2026-12-24T12:00:00.000Z'
        self.assertEqual(self.mod.validate_feedback(valid_feedback(selection=selection))['selection']['designId'], '03')

    def test_lists_are_unique_and_bounded(self):
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(compare=['01', '01']))
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(compare=['01', '02', '03', '04', '05']))
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(favorites=['99']))

    def test_missing_comment_key_rejected(self):
        comments = {key: '' for key in IDS if key != '10'}
        with self.assertRaises(self.mod.ValidationError):
            self.mod.validate_feedback(valid_feedback(comments=comments))


class HttpTests(ServerFixture):
    def test_static_whitelist_csp_and_no_directory_listing(self):
        status, headers, body = self.request('GET', '/')
        self.assertEqual(status, 200)
        self.assertIn('Ателье панели', body.decode('utf-8'))
        self.assertIn('Content-Security-Policy', headers)
        self.assertNotIn('Access-Control-Allow-Origin', headers)
        for path in ('/styles.css', '/taskbars.css', '/app.js', '/gui/art/tide.png', '/wallpaper/tide.png'):
            status, headers, body = self.request('GET', path)
            self.assertEqual(status, 200, path)
            self.assertGreater(len(body), 100, path)
        for path in ('/server.py', '/feedback.json', '/tests/test_server.py', '/feedback.backups/', '/ui-lab/taskbar/server.py', '/%2e%2e/server.py', '/index.html/../server.py'):
            status, _, _ = self.request('GET', path)
            self.assertEqual(status, 404, path)
        status, _, body = self.request('OPTIONS', '/api/feedback')
        self.assertEqual(status, 405)
        status, headers, _ = self.request('HEAD', '/api/health')
        self.assertEqual(status, 405)
        self.assertNotIn('Access-Control-Allow-Origin', headers)

    def test_health_reports_missing_file_without_creating_it(self):
        status, _, body = self.request('GET', '/api/health')
        self.assertEqual(status, 200)
        data = self.json_body(body)
        self.assertTrue(data['ok'])
        self.assertEqual(data['bind'], '127.0.0.1')
        self.assertFalse(data['exists'])
        self.assertEqual(data['feedbackPath'], 'ui-lab/taskbar/feedback.json')
        self.assertFalse(self.feedback_path.exists())
        status, _, body = self.request('GET', '/api/feedback')
        self.assertEqual(status, 200)
        self.assertEqual(self.json_body(body)['etag'], 'none')

    def test_rejects_foreign_origin_host_and_missing_csrf_headers(self):
        status, _, _ = self.request('GET', '/api/feedback', headers={'Origin': 'https://evil.example'})
        self.assertEqual(status, 403)
        status, _, _ = self.request('GET', '/api/feedback', headers={'Host': 'evil.example'})
        self.assertEqual(status, 403)
        status, _, _ = self.request('GET', '/api/feedback', headers={'Sec-Fetch-Site': 'cross-site'})
        self.assertEqual(status, 403)
        base = dict(self.headers)
        for bad in (
            {k: v for k, v in base.items() if k != 'Origin'},
            dict(base, Origin='https://evil.example'),
            dict(base, Origin=f'http://127.0.0.1:{self.port + 1}'),
            {k: v for k, v in base.items() if k != 'X-RustOS-Request'},
            dict(base, **{'X-RustOS-Request': 'other'}),
            dict(base, **{'Content-Type': 'text/plain'}),
        ):
            status, _, _ = self.put_feedback(valid_feedback(), headers=bad)
            self.assertIn(status, (403, 415))
            self.assertFalse(self.feedback_path.exists())
        status, _, _ = self.put_feedback(valid_feedback(), headers=base, )
        self.assertEqual(status, 200)
        status, _, _ = self.put_feedback(valid_feedback(), headers=dict(base, Origin='https://evil.example'))
        self.assertEqual(status, 403)
        status, _, _ = self.request('PUT', '/api/health', body='{}', headers=base)
        self.assertEqual(status, 405)
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=5)
        conn.putrequest('PUT', '/api/feedback', skip_host=True)
        conn.putheader('Host', f'127.0.0.1:{self.port}')
        for key, value in base.items():
            conn.putheader(key, value)
        conn.putheader('Content-Length', str(self.mod.MAX_BODY + 10))
        conn.endheaders()
        resp = conn.getresponse()
        self.assertEqual(resp.status, 413)
        resp.read()
        conn.close()

    def test_initial_save_read_and_exact_file(self):
        feedback = valid_feedback()
        status, _, body = self.put_feedback(feedback, base_etag='none')
        self.assertEqual(status, 200)
        data = self.json_body(body)
        self.assertEqual(data['revision'], 1)
        self.assertEqual(len(data['etag']), 64)
        self.assertEqual(data['feedback']['activeDesign'], '03')
        self.assertEqual(data['feedback']['comments']['03'], 'Комментарий к 03')
        self.assertTrue(self.feedback_path.is_file())
        raw = self.feedback_path.read_bytes()
        self.assertEqual(hashlib.sha256(raw).hexdigest(), data['etag'])
        on_disk = json.loads(raw.decode('utf-8'))
        self.assertEqual(on_disk['revision'], 1)
        self.assertEqual(on_disk['comments'], feedback['comments'])
        self.assertTrue(on_disk['savedAt'].endswith('Z'))
        status, headers, body = self.request('GET', '/api/feedback')
        self.assertEqual(status, 200)
        got = self.json_body(body)
        self.assertTrue(got['exists'])
        self.assertEqual(got['etag'], data['etag'])
        self.assertEqual(got['feedback'], on_disk)
        self.assertEqual(headers.get('Cache-Control'), 'no-store')
        self.assertFalse(self.backup_dir.exists())

    def test_revision_conflict_force_and_backups(self):
        status, _, body = self.put_feedback(valid_feedback(), base_etag='none')
        self.assertEqual(status, 200)
        rev1 = self.json_body(body)
        original = self.feedback_path.read_bytes()
        status, _, body = self.put_feedback(valid_feedback(activeDesign='05'), base_etag='none')
        self.assertEqual(status, 409)
        conflict = self.json_body(body)
        self.assertEqual(conflict['current']['etag'], rev1['etag'])
        self.assertEqual(conflict['current']['revision'], 1)
        self.assertEqual(conflict['current']['feedback']['activeDesign'], '03')
        self.assertEqual(self.feedback_path.read_bytes(), original)
        second = valid_feedback(activeDesign='05')
        status, _, body = self.put_feedback(second, base_etag=rev1['etag'])
        self.assertEqual(status, 200)
        rev2 = self.json_body(body)
        self.assertEqual(rev2['revision'], 2)
        backups = sorted(p for p in self.backup_dir.iterdir() if p.is_file())
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_bytes(), original)
        forced = valid_feedback(activeDesign='08')
        status, _, body = self.put_feedback(forced, base_etag='stale-etag', force=True)
        self.assertEqual(status, 200)
        rev3 = self.json_body(body)
        self.assertEqual(rev3['revision'], 3)
        self.assertEqual(rev3['feedback']['activeDesign'], '08')
        backups = sorted(p for p in self.backup_dir.iterdir() if p.is_file())
        self.assertEqual(len(backups), 2)
        self.assertIn(rev2['etag'], [hashlib.sha256(p.read_bytes()).hexdigest() for p in backups])

    def test_corrupt_existing_file_refused_until_explicit_force(self):
        broken = b'{"schema":"broken", not valid json'
        self.feedback_path.write_bytes(broken)
        status, _, body = self.request('GET', '/api/feedback')
        self.assertEqual(status, 422)
        data = self.json_body(body)
        self.assertEqual(data['error'], 'corrupt')
        self.assertEqual(data['etag'], hashlib.sha256(broken).hexdigest())
        status, _, body = self.request('GET', '/api/health')
        health = self.json_body(body)
        self.assertTrue(health['exists'])
        self.assertFalse(health['valid'])
        status, _, body = self.put_feedback(valid_feedback(), base_etag=data['etag'], force=False)
        self.assertEqual(status, 422)
        self.assertEqual(self.feedback_path.read_bytes(), broken)
        status, _, body = self.put_feedback(valid_feedback(), base_etag=data['etag'], force=True)
        self.assertEqual(status, 200)
        saved = self.json_body(body)
        self.assertEqual(saved['revision'], 1)
        self.assertEqual(saved['feedback']['activeDesign'], '03')
        backups = list(self.backup_dir.iterdir())
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_bytes(), broken)

    def test_invalid_feedback_and_bad_json_do_not_touch_file(self):
        status, _, _ = self.put_feedback(valid_feedback())
        self.assertEqual(status, 200)
        before = self.feedback_path.read_bytes()
        bad = valid_feedback()
        bad['mix']['confirmed'] = True
        bad['mix']['confirmedAt'] = '2026-12-24T12:00:00.000Z'
        bad['mix']['sources'] = {'base': '01', 'start': '01', 'tasks': '02', 'tray': '01'}
        status, _, body = self.put_feedback(bad, base_etag=hashlib.sha256(before).hexdigest())
        self.assertEqual(status, 422)
        self.assertEqual(self.json_body(body)['error'], 'invalid_feedback')
        self.assertEqual(self.feedback_path.read_bytes(), before)
        duplicate = b'{"baseEtag":"none","baseEtag":"none","force":false,"feedback":{}}'
        status, _, body = self.request('PUT', '/api/feedback', body=duplicate, headers=self.headers)
        self.assertEqual(status, 400)
        nan_body = b'{"baseEtag":"none","force":false,"feedback":NaN}'
        status, _, body = self.request('PUT', '/api/feedback', body=nan_body, headers=self.headers)
        self.assertEqual(status, 400)
        self.assertEqual(self.feedback_path.read_bytes(), before)

    def test_data_survives_server_restart(self):
        feedback = valid_feedback()
        feedback['comments']['01'] = 'Проверка восстановления после перезапуска'
        status, _, body = self.put_feedback(feedback, base_etag='none')
        self.assertEqual(status, 200)
        saved = self.json_body(body)
        self.stop_http()
        self.start_http()
        self.origin = f'http://127.0.0.1:{self.port}'
        status, _, body = self.request('GET', '/api/feedback')
        self.assertEqual(status, 200)
        got = self.json_body(body)
        self.assertEqual(got['revision'], 1)
        self.assertEqual(got['etag'], saved['etag'])
        self.assertEqual(got['feedback']['comments']['01'], 'Проверка восстановления после перезапуска')


if __name__ == '__main__':
    unittest.main(verbosity=2)
