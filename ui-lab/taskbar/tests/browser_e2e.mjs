#!/usr/bin/env node
// Изолированный браузерный прогон конструктора панели RustOS через CDP.
// Запуск в фазе проверки (не в CODE ONLY):
//   TASKBAR_ARTIFACTS=.wave-mvp/taskbar/qa-artifacts node ui-lab/taskbar/tests/browser_e2e.mjs
// Скрипт копирует конструктор во временный каталог, поднимает Chrome с отдельным
// --user-data-dir и сервер на свободном порту. Проектный feedback.json не затрагивается.

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const LAB = path.dirname(HERE);
const PROJECT = path.dirname(path.dirname(LAB));
const CHROME = process.env.CHROME_BIN || (fs.existsSync('/usr/bin/google-chrome') ? '/usr/bin/google-chrome' : '/usr/bin/chromium');
const STORAGE_KEY = 'rustos.taskbar.lab.v1';
const IDS = ['01', '02', '03', '04', '05', '06', '07', '08', '09', '10'];
const TITLES = ['Тихая гавань', 'Классическая пристань', 'Парчмент', 'Маяк', 'Двухэтажная рубка', 'Аптекарский флакон', 'Штурманская сетка', 'Стеклянная консоль', 'Приливная полоса', 'Маячная игла'];

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
function stamp() { return new Date().toISOString().replace(/[-:]/g, '').replace(/\..+/, ''); }
function log(message) { process.stdout.write('[e2e] ' + message + '\n'); }

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => { const port = srv.address().port; srv.close(() => resolve(port)); });
  });
}
async function waitFor(fn, timeoutMs, label, intervalMs = 100) {
  const start = Date.now();
  let lastError = null;
  while (Date.now() - start < timeoutMs) {
    try { const value = await fn(); if (value) return value; }
    catch (err) { lastError = err; }
    await sleep(intervalMs);
  }
  throw new Error('Таймаут ожидания: ' + label + (lastError ? ' (' + lastError.message + ')' : ''));
}

class CDP {
  constructor(url) {
    this.url = url; this.nextId = 1; this.pending = new Map(); this.events = [];
    this.errors = [];
    this.ws = null;
  }
  async connect() {
    this.ws = new WebSocket(this.url);
    await new Promise((resolve, reject) => {
      this.ws.addEventListener('open', resolve, { once: true });
      this.ws.addEventListener('error', () => reject(new Error('CDP WebSocket error')), { once: true });
    });
    this.ws.addEventListener('message', (event) => {
      let msg;
      try { msg = JSON.parse(String(event.data)); } catch (err) { return; }
      if (msg.id) {
        const waiter = this.pending.get(msg.id);
        if (!waiter) return;
        this.pending.delete(msg.id);
        if (msg.error) waiter.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
        else waiter.resolve(msg.result || {});
      } else if (msg.method) {
        this.events.push(msg);
        if (msg.method === 'Runtime.exceptionThrown') {
          const d = msg.params && msg.params.exceptionDetails;
          this.errors.push('exception: ' + (d && d.text ? d.text : 'unknown'));
        } else if (msg.method === 'Runtime.consoleAPICalled' && msg.params && msg.params.type === 'error') {
          const text = (msg.params.args || []).map((a) => a.value || a.description || '').join(' ');
          this.errors.push('console.error: ' + text);
        } else if (msg.method === 'Log.entryAdded' && msg.params && msg.params.entry && msg.params.entry.level === 'error') {
          this.errors.push('log: ' + msg.params.entry.text + ' ' + (msg.params.entry.url || ''));
        }
      }
    });
  }
  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
      setTimeout(() => {
        if (this.pending.has(id)) { this.pending.delete(id); reject(new Error('CDP timeout: ' + method)); }
      }, 15000);
    });
  }
  async eval(expression, awaitPromise = false) {
    const result = await this.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise, userGesture: true });
    if (result.exceptionDetails) {
      const d = result.exceptionDetails;
      throw new Error('JS exception: ' + (d.exception && d.exception.description ? d.exception.description : d.text));
    }
    return result.result ? result.result.value : undefined;
  }
  async navigate(url) {
    await this.send('Page.navigate', { url });
    await this.waitReady();
  }
  async reload() {
    await this.send('Page.reload', { ignoreCache: true });
    await this.waitReady();
  }
  async waitReady() {
    await waitFor(async () => (await this.eval('document.readyState')) === 'complete', 12000, 'document.readyState=complete');
    await waitFor(async () => (await this.eval('document.querySelectorAll(".design-card").length')) === 10, 8000, '10 карточек галереи');
    await sleep(150);
  }
  async screenshot(file) {
    const data = await this.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    await fsp.writeFile(file, Buffer.from(data.data, 'base64'));
  }
  async screenshotClip(file, selector) {
    await this.scrollTo(selector);
    const clipExpr = '(function(){var r=document.querySelector(' + JSON.stringify(selector) + ').getBoundingClientRect();return {x:r.left+window.scrollX,y:r.top+window.scrollY,width:r.width,height:r.height,scale:1};})()';
    const clip = await this.eval(clipExpr);
    const data = await this.send('Page.captureScreenshot', { format: 'png', clip, captureBeyondViewport: true });
    await fsp.writeFile(file, Buffer.from(data.data, 'base64'));
  }
  async move(x, y) { await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); }
  async clickPoint(x, y) {
    await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
    await this.send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 });
    await this.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 0, clickCount: 1 });
    await sleep(110);
  }
  async rect(selector) {
    const expr = '(function(){var e=document.querySelector(' + JSON.stringify(selector) + ');if(!e)return null;var r=e.getBoundingClientRect();return {x:r.left,y:r.top,w:r.width,h:r.height,right:r.right,bottom:r.bottom,cx:r.left+r.width/2,cy:r.top+r.height/2};})()';
    return this.eval(expr);
  }
  async scrollTo(selector) {
    const expr = '(function(){var e=document.querySelector(' + JSON.stringify(selector) + ');if(!e)return false;e.scrollIntoView({block:"center",inline:"center"});return true;})()';
    const found = await this.eval(expr);
    assert.ok(found, 'Элемент не найден: ' + selector);
    await sleep(110);
  }
  async click(selector) {
    await this.scrollTo(selector);
    const r = await this.rect(selector);
    assert.ok(r && r.w > 0 && r.h > 0, 'Элемент не виден: ' + selector);
    await this.clickPoint(r.cx, r.cy);
  }
  async key(key, code, vk, modifiers = 0) {
    await this.send('Input.dispatchKeyEvent', { type: 'keyDown', key, code: code || key, windowsVirtualKeyCode: vk || 0, nativeVirtualKeyCode: vk || 0, modifiers });
    await this.send('Input.dispatchKeyEvent', { type: 'keyUp', key, code: code || key, windowsVirtualKeyCode: vk || 0, nativeVirtualKeyCode: vk || 0, modifiers });
    await sleep(90);
  }
  async press(key) {
    const map = { Enter: ['Enter', 13], Escape: ['Escape', 27], Backspace: ['Backspace', 8], Tab: ['Tab', 9], ArrowLeft: ['ArrowLeft', 37], ArrowRight: ['ArrowRight', 39] };
    const pair = map[key] || [key, 0];
    await this.key(pair[0], pair[0], pair[1], 0);
  }
  async fill(selector, text, clear = true) {
    await this.scrollTo(selector);
    const r = await this.rect(selector);
    assert.ok(r && r.w > 0, 'Поле не видно: ' + selector);
    await this.clickPoint(r.cx, r.cy);
    if (clear) {
      await this.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65, modifiers: 2 });
      await this.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65, modifiers: 2 });
    }
    await this.send('Input.insertText', { text });
    await sleep(140);
  }
}

function startProc(cmd, args, options = {}) {
  const child = spawn(cmd, args, { stdio: ['ignore', 'pipe', 'pipe'], ...options });
  let stdout = '', stderr = '';
  child.stdout.on('data', (chunk) => { stdout += String(chunk); });
  child.stderr.on('data', (chunk) => { stderr += String(chunk); });
  child.getOutput = () => ({ stdout, stderr });
  return child;
}
async function stopProc(child) {
  if (!child || child.exitCode !== null) return;
  child.kill('SIGTERM');
  try { await waitFor(() => child.exitCode !== null, 4000, 'остановка процесса'); }
  catch (err) { child.kill('SIGKILL'); }
}

async function localFeedback(cdp) {
  const raw = await cdp.eval('localStorage.getItem(' + JSON.stringify(STORAGE_KEY) + ')');
  return raw ? JSON.parse(raw) : null;
}
async function readJsonFile(file) { return JSON.parse(await fsp.readFile(file, 'utf8')); }
async function waitServer(base, child) {
  try {
    await waitFor(async () => {
      const res = await fetch(base + 'api/health');
      if (!res.ok) return false;
      const data = await res.json();
      return data.ok === true && data.bind === '127.0.0.1';
    }, 12000, 'локальный сервер', 150);
  } catch (err) {
    if (child && typeof child.getOutput === 'function') {
      const out = child.getOutput();
      throw new Error(err.message + '\nSTDOUT: ' + out.stdout + '\nSTDERR: ' + out.stderr);
    }
    throw err;
  }
}

async function runOffline(cdp, labCopy, tempRoot, artifacts, downloadDir) {
  log('Фаза 1: офлайн file://, 10 композиций, DOM-взаимодействия');
  const fileUrl = pathToFileURL(path.join(labCopy, 'index.html')).href;
  await cdp.navigate(fileUrl);
  assert.equal(await cdp.eval('document.title'), 'RustOS · Ателье панели');
  assert.equal(await cdp.eval('document.querySelectorAll(".design-card").length'), 10);
  const bg = await cdp.eval('getComputedStyle(document.querySelector(".desktop-bg")).backgroundImage');
  assert.ok(bg.includes('tide.png'), 'Фон Tide не подключён: ' + bg);
  assert.equal(await cdp.eval('document.getElementById("serverPill").getAttribute("data-state")'), 'offline');
  const metrics = [];
  for (let idx = 0; idx < IDS.length; idx++) {
    const id = IDS[idx];
    await cdp.click('[data-pick="' + id + '"]');
    await sleep(220);
    assert.ok(await cdp.eval('document.querySelector(".rustdesk").classList.contains("tb-' + id + '")'), 'Не выбран tb-' + id);
    assert.equal(await cdp.eval('document.getElementById("stageTitle").textContent'), TITLES[idx]);
    assert.equal(await cdp.eval('document.querySelectorAll(".task-item").length'), 3);
    assert.equal(await cdp.eval('document.querySelectorAll(".rwin:not(.is-minimized)").length'), 2);
    assert.equal(await cdp.eval('document.querySelectorAll(".rwin.is-minimized").length'), 1);
    let root = await cdp.rect('.rustdesk');
    assert.ok(root.w > 400 && root.h > 220, 'Превью слишком мало: ' + JSON.stringify(root));
    metrics.push(await cdp.eval('(function(){var p=document.querySelector(".panel");var r=p.getBoundingClientRect();var s=getComputedStyle(p);var root=document.querySelector(".rustdesk").getBoundingClientRect();return {id:"' + id + '",left:Math.round(r.left-root.left),top:Math.round(r.top-root.top),w:Math.round(r.width),h:Math.round(r.height),radius:s.borderRadius};})()'));
    await cdp.screenshot(path.join(artifacts, 'preview-' + id + '.png'));
    await cdp.screenshotClip(path.join(artifacts, 'scene-' + id + '.png'), '.rustdesk');
    root = await cdp.rect('.rustdesk');

    // Реакция на нижний край: указатель у самого низа, затем уход наверх.
    await cdp.move(root.x + root.w / 2, root.bottom - 3);
    await sleep(id === '10' ? 360 : 240);
    assert.ok(await cdp.eval('document.querySelector(".rustdesk").classList.contains("is-edge")'), 'Нет реакции края у ' + id);
    if (id === '10') {
      const dock = await cdp.rect('.p-10');
      const opacity = Number(await cdp.eval('getComputedStyle(document.querySelector(".p-10")).opacity'));
      assert.ok(dock && dock.w > 80 && dock.bottom <= root.bottom + 2 && opacity > 0.85, 'Скрытый док 10 не раскрылся у края');
    }
    await cdp.click('#edgeDemoBtn');
    assert.equal(await cdp.eval('document.getElementById("edgeDemoBtn").getAttribute("aria-pressed")'), 'true');
    assert.ok((await cdp.eval('document.getElementById("edgeBtnText").textContent')).includes('закреплён'));
    await cdp.scrollTo('.rustdesk');
    await sleep(120);

    // Hover и нажатие по «Пуску» через настоящие события указателя.
    const startRect = await cdp.rect('.start-btn');
    assert.ok(startRect && startRect.w > 12 && startRect.h > 12, 'Кнопка Пуск не видна в ' + id);
    const idleFilter = await cdp.eval('getComputedStyle(document.querySelector(".start-btn")).filter');
    await cdp.move(startRect.cx, startRect.cy);
    await sleep(240);
    const hoverFilter = await cdp.eval('getComputedStyle(document.querySelector(".start-btn")).filter');
    assert.notEqual(hoverFilter, idleFilter, 'Нет hover-состояния Пуска в ' + id);
    await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: startRect.cx, y: startRect.cy, button: 'left', buttons: 1, clickCount: 1 });
    await sleep(40);
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: startRect.cx, y: startRect.cy, button: 'left', buttons: 0, clickCount: 1 });
    await sleep(260);
    assert.ok(await cdp.eval('document.querySelector(".start-menu") !== null'), 'Пуск не открылся в ' + id);
    assert.ok(await cdp.eval('document.querySelector(".start-menu").classList.contains("sm-' + id + '")'), 'Неверный тип меню у ' + id);
    assert.equal(await cdp.eval('document.activeElement && document.activeElement.classList.contains("start-search-input")'), true, 'Фокус не в поиске Пуска у ' + id);
    const rootForMenu = await cdp.rect('.rustdesk');
    const menu = await cdp.rect('.start-menu');
    assert.ok(menu.x >= rootForMenu.x - 2 && menu.y >= rootForMenu.y - 2 && menu.right <= rootForMenu.right + 2 && menu.bottom <= rootForMenu.bottom + 2, 'Меню выходит за границы превью у ' + id + ': ' + JSON.stringify({ menu, root: rootForMenu }));
    const appIds = await cdp.eval('Array.from(new Set(Array.from(document.querySelectorAll(".start-menu [data-open-app]")).map(function(e){return e.getAttribute("data-open-app");}))).sort().join(",")');
    assert.equal(appIds, 'about,browser,editor,exchange,files,settings,tasks,terminal', 'В меню не все 8 приложений у ' + id);
    if (['03', '07', '10'].includes(id)) {
      await cdp.screenshot(path.join(artifacts, 'start-' + id + '.png'));
      await cdp.screenshotClip(path.join(artifacts, 'scene-start-' + id + '.png'), '.rustdesk');
    }
    await cdp.send('Input.insertText', { text: 'настройки' });
    await sleep(180);
    const visible = await cdp.eval('Array.from(document.querySelectorAll(".start-menu [data-open-app]")).filter(function(e){return !e.hidden && e.getBoundingClientRect().width>0;}).map(function(e){return e.getAttribute("data-open-app");})');
    assert.ok(visible.length > 0 && visible.every((v) => v === 'settings'), 'Поиск «настройки» дал неверные результаты у ' + id + ': ' + JSON.stringify(visible));
    await cdp.press('Enter');
    await sleep(240);
    assert.equal(await cdp.eval('document.querySelector(".start-menu") === null'), true, 'Меню не закрылось после открытия приложения у ' + id);
    assert.equal(await cdp.eval('!!document.querySelector(".rwin[data-window=settings]") && !document.querySelector(".rwin[data-window=settings]").classList.contains("is-minimized")'), true, 'Settings не открылся у ' + id);
    assert.equal(await cdp.eval('document.querySelectorAll(".task-item").length'), 4);
    await cdp.click('[data-win-action="close"][data-app="settings"]');
    await sleep(180);
    assert.equal(await cdp.eval('document.querySelectorAll(".task-item").length'), 3);
    assert.equal(await cdp.eval('document.querySelector(".rwin[data-window=settings]") === null'), true);

    // Задачи: восстановить свёрнутый Browser, затем свернуть его повторным кликом.
    if (id === '10') {
      await cdp.move(root.x + root.w / 2, root.bottom - 3);
      await sleep(320);
    }
    await cdp.click('.task-btn[data-app="browser"]');
    await sleep(200);
    assert.ok(await cdp.eval('!document.querySelector(".rwin[data-window=browser]").classList.contains("is-minimized") && document.querySelector(".task-item.task-app-browser").classList.contains("is-active")'), 'Browser не восстановлен у ' + id);
    await cdp.click('.task-btn[data-app="browser"]');
    await sleep(200);
    assert.ok(await cdp.eval('document.querySelector(".rwin[data-window=browser]").classList.contains("is-minimized") && document.querySelectorAll(".rwin:not(.is-minimized)").length===2'), 'Browser не свернулся у ' + id);

    // Трей, громкость, календарь.
    await cdp.click('.tray-btn[data-tray-focus="wifi"]');
    await sleep(200);
    assert.ok(await cdp.eval('!!document.querySelector(".tray-pop")'), 'Трей-поповер не открылся у ' + id);
    await cdp.click('.tray-tile[data-action="toggle-wifi"]');
    await sleep(180);
    assert.equal(await cdp.eval('document.querySelector(".tray-tile[data-action=toggle-wifi]").getAttribute("aria-pressed")'), 'false');
    assert.ok(await cdp.eval('document.querySelector(".tray-btn[data-tray-focus=wifi]").classList.contains("is-off")'));
    await cdp.click('.tray-tile[data-action="toggle-wifi"]');
    await sleep(180);
    assert.equal(await cdp.eval('document.querySelector(".tray-tile[data-action=toggle-wifi]").getAttribute("aria-pressed")'), 'true');
    await cdp.eval('(function(){var s=document.querySelector("[data-volume]");s.value=35;s.dispatchEvent(new Event("input",{bubbles:true}));return true;})()');
    await sleep(100);
    assert.equal(await cdp.eval('document.querySelector("[data-volume-out]").textContent'), '35%');
    assert.ok((await cdp.eval('document.querySelector(".tray-btn[data-tray-focus=volume]").title')).includes('35%'));
    await cdp.click('.tray-pop .pop-foot [data-action="close-overlay"]');
    await sleep(160);
    assert.equal(await cdp.eval('document.querySelector(".tray-pop") === null'), true);
    await cdp.click('.clock-btn');
    await sleep(200);
    assert.ok(await cdp.eval('!!document.querySelector(".clock-pop")'), 'Календарь не открылся у ' + id);
    assert.ok((await cdp.eval('document.querySelectorAll(".cal-grid span:not(.is-dow)").length')) >= 28);
    await cdp.press('Escape');
    await sleep(160);
    assert.equal(await cdp.eval('document.querySelector(".clock-pop") === null'), true, 'Esc не закрыл календарь у ' + id);

    // Отдельный комментарий к каждому варианту + избранное + сравнение.
    await cdp.click('[data-side-tab="design"]');
    await sleep(160);
    const commentText = 'QA-комментарий к ' + id + ': геометрия и поведение проверены.';
    await cdp.fill('#commentBox', commentText, true);
    const env1 = await localFeedback(cdp);
    assert.ok(env1 && env1.feedback.comments[id] === commentText, 'Комментарий ' + id + ' не попал в localStorage');
    if (['01', '03', '07', '10'].includes(id)) {
      await cdp.click('.card-star[data-star="' + id + '"]');
      await sleep(140);
      assert.ok((await localFeedback(cdp)).feedback.favorites.includes(id), 'Звезда не сохранилась: ' + id);
      await cdp.click('[data-side-tab="design"]');
      await sleep(120);
      await cdp.click('[data-side-action="compare"]');
      await sleep(150);
      assert.ok((await localFeedback(cdp)).feedback.compare.includes(id), 'Сравнение не сохранилось: ' + id);
    }
    log('  композиция ' + id + ' · ' + TITLES[idx] + ' OK');
  }
  assert.ok(new Set(metrics.map((m) => JSON.stringify([m.left, m.top, m.w, m.h, m.radius]))).size >= 8, 'Геометрия композиций недостаточно разная');
  await fsp.writeFile(path.join(artifacts, 'geometry.json'), JSON.stringify(metrics, null, 2));

  // Пятая композиция не должна попасть в сравнение; открываем окно сравнения.
  await cdp.click('[data-pick="02"]');
  await sleep(200);
  await cdp.click('[data-side-action="compare"]');
  await sleep(160);
  assert.equal((await localFeedback(cdp)).feedback.compare.length, 4, 'Лимит сравнения 4 нарушен');
  await cdp.click('#compareNowBtn');
  await sleep(360);
  assert.equal(await cdp.eval('document.querySelectorAll("#compareBody .compare-item").length'), 4);
  assert.equal(await cdp.eval('document.querySelectorAll("#compareBody .compare-screen-wrap .rustdesk.is-inert").length'), 4);
  await cdp.screenshot(path.join(artifacts, 'compare.png'));
  await cdp.click('[data-close-dialog="compareDialog"]');
  await sleep(160);
  assert.equal(await cdp.eval('document.getElementById("compareDialog").open'), false);
  log('  сравнение 4 композиций OK');

  // Выбор только через подтверждение.
  await cdp.click('[data-pick="03"]');
  await sleep(200);
  await cdp.click('[data-side-action="choose"]');
  await sleep(200);
  assert.equal(await cdp.eval('document.getElementById("confirmDialog").open'), true);
  assert.ok((await cdp.eval('document.getElementById("confirmTitle").textContent')).includes('Парчмент'));
  await cdp.click('#confirmOk');
  await sleep(300);
  const chosen = await localFeedback(cdp);
  assert.equal(chosen.feedback.selection.designId, '03');
  assert.equal(chosen.feedback.selection.confirmed, true);
  assert.ok(chosen.feedback.selection.confirmedAt);
  assert.ok(chosen.feedback.selection.comment.includes('QA-комментарий к 03'));
  assert.ok((await cdp.eval('document.getElementById("stageTags").textContent')).includes('подтверждённый выбор'));
  log('  подтверждение одиночного выбора 03 OK');
  return fileUrl;
}

async function runOfflinePersistence(cdp, artifacts, downloadDir, tempRoot) {
  log('Фаза 1b: экспорт/импорт, восстановление file://, полный экран и клавиатура');
  let downloadConfigured = false;
  try { await cdp.send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: downloadDir, eventsEnabled: true }); downloadConfigured = true; } catch (err) {}
  if (!downloadConfigured) await cdp.send('Page.setDownloadBehavior', { behavior: 'allow', downloadPath: downloadDir });
  await cdp.click('#exportBtn');
  const exported = await waitFor(async () => {
    const names = (await fsp.readdir(downloadDir)).filter((n) => n.startsWith('rustos-taskbar-feedback-') && n.endsWith('.json'));
    if (!names.length) return null;
    const file = path.join(downloadDir, names[0]);
    const stat = await fsp.stat(file);
    return stat.size > 200 ? file : null;
  }, 6000, 'скачанный экспорт JSON', 150);
  const exportedJson = await readJsonFile(exported);
  assert.equal(exportedJson.schema, 'rustos.taskbar.feedback');
  assert.equal(Object.keys(exportedJson.comments).length, 10);
  assert.equal(exportedJson.selection.designId, '03');
  assert.equal(exportedJson.selection.confirmed, true);
  assert.ok(exportedJson.comments['10'].includes('QA-комментарий к 10'));
  assert.ok(exportedJson.favorites.includes('10'));
  log('  экспорт JSON OK: ' + path.basename(exported));

  exportedJson.comments['04'] = 'Импортированный комментарий к Маяку';
  exportedJson.activeDesign = '05';
  const importFile = path.join(tempRoot, 'import-check.json');
  await fsp.writeFile(importFile, JSON.stringify(exportedJson, null, 2));
  await cdp.send('DOM.enable');
  const doc = await cdp.send('DOM.getDocument', { depth: 2 });
  const node = await cdp.send('DOM.querySelector', { nodeId: doc.root.nodeId, selector: '#importFile' });
  assert.ok(node.nodeId, 'Не найдено поле импорта');
  await cdp.send('DOM.setFileInputFiles', { files: [importFile], nodeId: node.nodeId });
  await sleep(350);
  assert.equal(await cdp.eval('document.getElementById("confirmDialog").open'), true, 'Импорт не запросил подтверждение');
  assert.ok((await cdp.eval('document.getElementById("confirmTitle").textContent')).includes('Заменить'));
  await cdp.click('#confirmOk');
  await sleep(420);
  const afterImport = await localFeedback(cdp);
  assert.equal(afterImport.feedback.activeDesign, '05');
  assert.equal(afterImport.feedback.comments['04'], 'Импортированный комментарий к Маяку');
  assert.equal(afterImport.feedback.selection.designId, '03');
  assert.ok(await cdp.eval('document.querySelector(".rustdesk").classList.contains("tb-05")'));
  log('  импорт JSON с подтверждением OK');

  await cdp.reload();
  await sleep(280);
  assert.ok(await cdp.eval('document.querySelector(".rustdesk").classList.contains("tb-05")'), 'После reload не восстановлен активный вариант 05');
  const restored = await localFeedback(cdp);
  assert.equal(restored.feedback.comments['04'], 'Импортированный комментарий к Маяку');
  assert.equal(restored.feedback.selection.confirmed, true);
  assert.equal((await cdp.eval('document.querySelectorAll(".design-card").length')), 10);
  assert.ok((await cdp.eval('document.getElementById("serverPillText").textContent')).includes('Офлайн'));
  log('  восстановление localStorage после reload OK');

  await cdp.click('#fullscreenBtn');
  await sleep(260);
  assert.equal(await cdp.eval('document.body.classList.contains("is-preview-fullscreen")'), true);
  const fsRect = await cdp.rect('#stageCard');
  const vp = await cdp.eval('({w:window.innerWidth,h:window.innerHeight})');
  assert.ok(Math.abs(fsRect.x) <= 1 && Math.abs(fsRect.y) <= 1 && Math.abs(fsRect.w - vp.w) <= 1 && Math.abs(fsRect.h - vp.h) <= 1, 'Полноэкранный слой не покрывает окно');
  await cdp.screenshot(path.join(artifacts, 'fullscreen-05.png'));
  await cdp.press('Escape');
  await sleep(220);
  assert.equal(await cdp.eval('document.body.classList.contains("is-preview-fullscreen")'), false);
  await cdp.press('ArrowRight');
  await sleep(260);
  assert.ok(await cdp.eval('document.querySelector(".rustdesk").classList.contains("tb-06")'), 'Стрелка вправо не переключила композицию');
  log('  полный экран, Esc и навигация стрелками OK');
}

async function setSelect(cdp, selector, value) {
  const expr = '(function(){var s=document.querySelector(' + JSON.stringify(selector) + ');if(!s)return false;s.value=' + JSON.stringify(value) + ';s.dispatchEvent(new Event("change",{bubbles:true}));return true;})()';
  assert.equal(await cdp.eval(expr), true, 'Не найден select ' + selector);
  await sleep(180);
}

async function runHttp(cdp, ctx) {
  log('Фаза 2: HTTP-сервер, автосохранение, сборка, выбор, перезапуск');
  const base = ctx.base;
  const feedbackFile = path.join(ctx.labCopy, 'feedback.json');
  assert.equal(fs.existsSync(feedbackFile), false, 'Изолированный feedback.json должен отсутствовать до действий');
  await cdp.navigate(base);
  await waitFor(async () => (await cdp.eval('document.getElementById("serverPill").getAttribute("data-state")')) === 'synced', 6000, 'синхронизация после загрузки');
  assert.ok((await cdp.eval('document.getElementById("serverPillText").textContent')).includes('Сервер готов'));
  assert.equal(fs.existsSync(feedbackFile), false, 'Холодный GET не должен создавать feedback.json');

  // Избранное для автоподстановки сборки.
  for (const id of ['03', '07', '10', '01']) {
    await cdp.click('.card-star[data-star="' + id + '"]');
    await sleep(160);
  }
  assert.equal((await localFeedback(cdp)).feedback.favorites.join(','), '03,07,10,01');
  await cdp.click('[data-pick="03"]');
  await sleep(220);
  await cdp.click('[data-side-tab="design"]');
  await sleep(150);
  await cdp.fill('#commentBox', 'HTTP-комментарий к Парчменту: проверить читаемость.', true);
  await waitFor(() => fs.existsSync(feedbackFile), 5000, 'feedback.json после автосохранения');
  await waitFor(async () => (await cdp.eval('document.getElementById("serverPill").getAttribute("data-state")')) === 'synced', 6000, 'состояние synced');
  let saved = await readJsonFile(feedbackFile);
  assert.equal(saved.schema, 'rustos.taskbar.feedback');
  assert.equal(saved.comments['03'], 'HTTP-комментарий к Парчменту: проверить читаемость.');
  assert.equal(saved.favorites.join(','), '03,07,10,01');
  assert.ok(saved.revision >= 1 && typeof saved.savedAt === 'string' && !Number.isNaN(Date.parse(saved.savedAt)));
  log('  автосохранение комментария и избранного в feedback.json OK (rev ' + saved.revision + ')');

  // Сборка из четырёх разных источников.
  await cdp.click('[data-side-tab="mix"]');
  await sleep(160);
  await cdp.click('[data-side-action="autofill-mix"]');
  await sleep(260);
  let src = (await localFeedback(cdp)).feedback.mix.sources;
  assert.deepEqual(src, { base: '03', start: '07', tasks: '10', tray: '01' });
  await setSelect(cdp, '[data-mix-source="tasks"]', '05');
  await setSelect(cdp, '[data-mix-source="tray"]', '10');
  assert.equal(await cdp.eval('document.querySelector("[data-mix-source=base]").value + "," + document.querySelector("[data-mix-source=start]").value + "," + document.querySelector("[data-mix-source=tasks]").value + "," + document.querySelector("[data-mix-source=tray]").value'), '03,07,05,10');
  assert.equal(await cdp.eval('document.getElementById("modeMixBtn").disabled'), false);
  await cdp.click('[data-side-action="preview-mix"]');
  await sleep(440);
  const mixClasses = await cdp.eval('(function(){var r=document.querySelector(".rustdesk");return ["tb-03","tasks-05","tray-10"].filter(function(c){return r.classList.contains(c);}).length;})()');
  assert.equal(mixClasses, 3, 'Сборка не применила основу/задачи/трей');
  assert.ok(await cdp.eval('document.querySelector(".task-group.tk-05") !== null'));
  assert.ok(await cdp.eval('document.querySelector(".tray-group.tr-10") !== null'));
  await cdp.screenshotClip(path.join(ctx.artifacts, 'scene-mix.png'), '.rustdesk');
  // Реальная интерактивность смешанной панели: задачи, меню источника 07, трей источника 10.
  await cdp.click('.task-btn[data-app="browser"]');
  await sleep(200);
  assert.ok(await cdp.eval('!document.querySelector(".rwin[data-window=browser]").classList.contains("is-minimized")'));
  await cdp.click('.task-btn[data-app="browser"]');
  await sleep(180);
  await cdp.click('.start-btn');
  await sleep(300);
  assert.ok(await cdp.eval('!!document.querySelector(".start-menu.sm-07")'), 'В сборке не открылось меню источника 07');
  assert.equal(await cdp.eval('document.querySelectorAll(".start-menu.sm-07 [data-open-app]").length') >= 8, true);
  await cdp.screenshot(path.join(ctx.artifacts, 'mix-start.png'));
  await cdp.screenshotClip(path.join(ctx.artifacts, 'scene-mix-start.png'), '.rustdesk');
  await cdp.press('Escape');
  await sleep(180);
  await cdp.click('.tray-btn[data-tray-focus="wifi"]');
  await sleep(220);
  assert.ok(await cdp.eval('!!document.querySelector(".tray-pop.tr-10")'));
  await cdp.press('Escape');
  await sleep(180);
  await cdp.click('[data-side-tab="mix"]');
  await sleep(140);
  await cdp.fill('#mixComment', 'Итог QA: основа 03, навигатор 07, задачи 05, скрытый трей 10.', true);
  await cdp.click('[data-side-action="confirm-mix"]');
  await sleep(200);
  assert.equal(await cdp.eval('document.getElementById("confirmDialog").open'), true);
  assert.ok((await cdp.eval('document.getElementById("confirmTitle").textContent')).includes('Подтвердить сборку'));
  await cdp.click('#confirmOk');
  await sleep(400);
  const confirmedMix = (await localFeedback(cdp)).feedback.mix;
  assert.equal(confirmedMix.confirmed, true);
  assert.ok(confirmedMix.confirmedAt);
  assert.equal(confirmedMix.comment, 'Итог QA: основа 03, навигатор 07, задачи 05, скрытый трей 10.');
  await waitFor(async () => {
    if (!fs.existsSync(feedbackFile)) return false;
    try { const d = await readJsonFile(feedbackFile); return d.mix.confirmed === true && d.mix.sources.tasks === '05'; } catch (e) { return false; }
  }, 6000, 'сохранение подтверждённой сборки');
  await cdp.screenshot(path.join(ctx.artifacts, 'mix-preview.png'));
  log('  сборка 03/07/05/10 и подтверждение OK');

  // Изменение источника снимает подтверждение; возврат и повторное подтверждение.
  await setSelect(cdp, '[data-mix-source="base"]', '01');
  assert.equal((await localFeedback(cdp)).feedback.mix.confirmed, false, 'Смена источника должна снять подтверждение');
  assert.equal((await localFeedback(cdp)).feedback.mix.confirmedAt, null);
  await setSelect(cdp, '[data-mix-source="base"]', '03');
  assert.equal((await localFeedback(cdp)).feedback.mix.confirmed, false);
  await cdp.click('[data-side-action="confirm-mix"]');
  await sleep(190);
  await cdp.click('#confirmOk');
  await sleep(350);
  assert.equal((await localFeedback(cdp)).feedback.mix.confirmed, true);

  // Одиночный выбор параллельно со сборкой: оба подтверждения должны сохраниться раздельно.
  await cdp.click('[data-pick="07"]');
  await sleep(240);
  await cdp.click('[data-side-tab="design"]');
  await sleep(140);
  await cdp.fill('#commentBox', 'Навигатор 07: нравится угловая сетка и моноширинные метки.', true);
  await cdp.click('[data-side-action="choose"]');
  await sleep(200);
  await cdp.click('#confirmOk');
  await sleep(350);
  await waitFor(async () => {
    try { const d = await readJsonFile(feedbackFile); return d.selection.confirmed === true && d.selection.designId === '07' && d.mix.confirmed === true; } catch (e) { return false; }
  }, 6500, 'сохранение выбора 07 и сборки');
  saved = await readJsonFile(feedbackFile);
  assert.equal(saved.selection.designId, '07');
  assert.equal(saved.mix.sources.base, '03');
  assert.equal(saved.activeDesign, '07');
  await cdp.click('[data-side-tab="final"]');
  await sleep(160);
  assert.ok((await cdp.eval('document.querySelectorAll(".final-choice.is-set").length')) >= 2);
  await cdp.click('[data-side-action="save-now"]');
  await waitFor(async () => (await cdp.eval('document.getElementById("serverPill").getAttribute("data-state")')) === 'synced', 6000, 'ручное сохранение');
  const beforeRestart = await readJsonFile(feedbackFile);
  const revBefore = beforeRestart.revision;
  await cdp.screenshot(path.join(ctx.artifacts, 'final-http.png'));
  log('  одиночный выбор 07 + сборка + ручное сохранение OK (rev ' + revBefore + ')');

  // Перезапуск сервера и повторное открытие страницы в том же тестовом профиле.
  await stopProc(ctx.server);
  ctx.server = spawn('python3', [path.join(ctx.labCopy, 'server.py'), '--port', String(ctx.port)], { stdio: ['ignore', 'pipe', 'pipe'] });
  ctx.server.stdout.on('data', () => {});
  ctx.server.stderr.on('data', () => {});
  await waitServer(base, ctx.server);
  await cdp.reload();
  await waitFor(async () => (await cdp.eval('document.getElementById("serverPill").getAttribute("data-state")')) === 'synced', 6000, 'синхронизация после перезапуска');
  const afterRestart = await localFeedback(cdp);
  assert.equal(afterRestart.feedback.selection.designId, '07');
  assert.equal(afterRestart.feedback.selection.confirmed, true);
  assert.equal(afterRestart.feedback.mix.confirmed, true);
  assert.equal(afterRestart.feedback.mix.sources.tasks, '05');
  assert.equal(afterRestart.feedback.comments['03'], 'HTTP-комментарий к Парчменту: проверить читаемость.');
  assert.ok(typeof afterRestart.baseEtag === 'string' && afterRestart.baseEtag.length === 64);
  assert.equal(afterRestart.feedback.revision, revBefore);
  assert.equal(afterRestart.feedback.savedAt, beforeRestart.savedAt);
  assert.ok(await cdp.eval('document.querySelector(".rustdesk").classList.contains("tb-07")'));
  assert.equal(await cdp.eval('document.getElementById("stageTitle").textContent'), 'Штурманская сетка');
  assert.equal((await readJsonFile(feedbackFile)).revision, revBefore, 'Перезапуск/открытие не должны менять ревизию');
  log('  перезапуск сервера + reload: выбор, сборка и комментарии восстановлены OK');

  // Адаптивность: узкий экран не должен иметь горизонтальной прокрутки.
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: false });
  await cdp.reload();
  await sleep(350);
  const widths = await cdp.eval('({inner:window.innerWidth,scroll:document.documentElement.scrollWidth,body:document.body.scrollWidth})');
  assert.ok(widths.scroll <= widths.inner + 1 && widths.body <= widths.inner + 1, 'Горизонтальный overflow на 390px: ' + JSON.stringify(widths));
  await cdp.screenshot(path.join(ctx.artifacts, 'mobile-390.png'));
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });
  await cdp.reload();
  await sleep(250);
  log('  адаптивность 390×844 без горизонтальной прокрутки OK');
}

async function main() {
  assert.ok(fs.existsSync(CHROME), 'Chrome не найден: ' + CHROME);
  const tempRoot = await fsp.mkdtemp(path.join(os.tmpdir(), 'rustos-taskbar-e2e-'));
  const labCopy = path.join(tempRoot, 'project', 'ui-lab', 'taskbar');
  const artSource = path.join(tempRoot, 'project', 'gui', 'art');
  const profileDir = path.join(tempRoot, 'chrome-profile');
  const downloadDir = path.join(tempRoot, 'downloads');
  const artifactsEnv = process.env.TASKBAR_ARTIFACTS || path.join(tempRoot, 'artifacts');
  const artifacts = path.resolve(artifactsEnv);
  await fsp.mkdir(labCopy, { recursive: true });
  await fsp.mkdir(artSource, { recursive: true });
  await fsp.mkdir(profileDir, { recursive: true });
  await fsp.mkdir(downloadDir, { recursive: true });
  await fsp.mkdir(artifacts, { recursive: true });
  for (const name of ['server.py', 'index.html', 'styles.css', 'taskbars.css', 'app.js']) {
    await fsp.copyFile(path.join(LAB, name), path.join(labCopy, name));
  }
  await fsp.copyFile(path.join(PROJECT, 'gui', 'art', 'tide.png'), path.join(artSource, 'tide.png'));
  const serverPort = await freePort();
  const debugPort = await freePort();
  const base = 'http://127.0.0.1:' + serverPort + '/';
  const ctx = { labCopy, port: serverPort, base, artifacts, server: null };
  let chrome = null;
  let cdp = null;
  let failed = null;
  try {
    ctx.server = spawn('python3', [path.join(labCopy, 'server.py'), '--port', String(serverPort)], { stdio: ['ignore', 'pipe', 'pipe'] });
    let serverLog = '';
    ctx.server.stdout.on('data', (chunk) => { serverLog += String(chunk); });
    ctx.server.stderr.on('data', (chunk) => { serverLog += String(chunk); });
    ctx.serverLog = () => serverLog;
    await waitServer(base, ctx.server);
    log('изолированный сервер: ' + base + ' · копия ' + labCopy);
    const flags = [
      '--headless=new', '--no-sandbox', '--disable-gpu', '--hide-scrollbars', '--no-first-run',
      '--no-default-browser-check', '--disable-background-networking', '--disable-component-update',
      '--disable-sync', '--disable-features=Translate,MediaRouter,OptimizationHints',
      '--allow-file-access-from-files', '--remote-allow-origins=*',
      '--window-size=1600,1000', '--remote-debugging-port=' + debugPort,
      '--user-data-dir=' + profileDir, 'about:blank'
    ];
    chrome = startProc(CHROME, flags);
    await waitFor(async () => {
      try { const res = await fetch('http://127.0.0.1:' + debugPort + '/json/version'); return res.ok; }
      catch (err) { return false; }
    }, 15000, 'Chrome DevTools', 200);
    const targets = await (await fetch('http://127.0.0.1:' + debugPort + '/json/list')).json();
    const target = targets.find((t) => t.type === 'page');
    assert.ok(target && target.webSocketDebuggerUrl, 'Не найдена страница Chrome для CDP');
    cdp = new CDP(target.webSocketDebuggerUrl);
    await cdp.connect();
    await cdp.send('Page.enable');
    await cdp.send('Runtime.enable');
    await cdp.send('Log.enable');
    await cdp.send('DOM.enable');
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });
    log('Chrome запущен с отдельным профилем: ' + profileDir);
    await runOffline(cdp, labCopy, tempRoot, artifacts, downloadDir);
    await runOfflinePersistence(cdp, artifacts, downloadDir, tempRoot);
    await runHttp(cdp, ctx);
    const unexpected = cdp.errors.filter((e) => !e.includes('favicon'));
    await fsp.writeFile(path.join(artifacts, 'console-errors.json'), JSON.stringify(unexpected, null, 2));
    assert.equal(unexpected.length, 0, 'Ошибки консоли/исключения: ' + JSON.stringify(unexpected.slice(0, 5)));
    const pixelScript = path.join(HERE, 'check_pixels.py');
    const pixel = spawnSync('python3', [pixelScript, artifacts], { encoding: 'utf8' });
    process.stdout.write(pixel.stdout || '');
    if (pixel.stderr) process.stderr.write(pixel.stderr);
    assert.equal(pixel.status, 0, 'Пиксельная проверка не прошла');
    const summary = { ok: true, date: new Date().toISOString(), designs: 10, artifacts, url: 'file://…/ui-lab/taskbar/index.html + ' + base, checks: ['gallery10', 'edge-reaction', 'start-search', 'windows-tasks', 'tray-clock', 'comments10', 'favorites-compare4', 'single-choice-confirm', 'export-import-offline', 'localStorage-reload', 'fullscreen-accessibility', 'mix-4-sources', 'mix-confirm-reset', 'http-autosave', 'server-restart', 'mobile-390'] };
    await fsp.writeFile(path.join(artifacts, 'summary.json'), JSON.stringify(summary, null, 2));
    log('ВСЕ ПРОВЕРКИ ПРОЙДЕНЫ. Артефакты: ' + artifacts);
  } catch (err) {
    failed = err;
    process.stderr.write('[e2e] FAIL: ' + (err && err.stack ? err.stack : String(err)) + '\n');
    if (cdp) {
      try { await cdp.screenshot(path.join(artifacts, 'failure.png')); } catch (e2) {}
      try { await fsp.writeFile(path.join(artifacts, 'console-errors.json'), JSON.stringify(cdp.errors, null, 2)); } catch (e3) {}
    }
    try { await fsp.writeFile(path.join(artifacts, 'server.log'), ctx.serverLog ? ctx.serverLog() : ''); } catch (e4) {}
  } finally {
    if (cdp && cdp.ws) { try { cdp.ws.close(); } catch (err) {} }
    await stopProc(chrome);
    await stopProc(ctx.server);
    if (process.env.KEEP_TEMP) log('Временный каталог сохранён: ' + tempRoot);
    else await fsp.rm(tempRoot, { recursive: true, force: true });
  }
  if (failed) process.exit(1);
}

main().catch((err) => { process.stderr.write('[e2e] FATAL: ' + (err && err.stack ? err.stack : String(err)) + '\n'); process.exit(2); });
