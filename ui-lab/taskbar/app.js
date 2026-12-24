(function () {
  'use strict';

  const SCHEMA = 'rustos.taskbar.feedback';
  const VERSION = 1;
  const STORAGE_KEY = 'rustos.taskbar.lab.v1';
  const FEEDBACK_FILE = 'ui-lab/taskbar/feedback.json';
  const MAX_COMMENT = 4000;
  const APP_ORDER = ['terminal', 'files', 'browser', 'editor', 'tasks', 'settings', 'exchange', 'about'];
  const MIX_KEYS = ['base', 'start', 'tasks', 'tray'];

  const DESIGNS = [
    {
      id: '01', name: 'Тихая гавань', family: 'Плавающий док',
      desc: 'Три плавающих острова над нижним краем: спокойная гавань для рабочего стола.',
      tags: ['Плавающий док', 'По центру', 'Стекло'],
      geometry: 'Три отдельные капсулы по центру: маяк, поиск и «Пуск» слева, задачи в середине, трей справа. Высота 52 px, отступ от края 10 px, радиус 999 px.',
      startDesc: 'Карточка 580×430 по центру: поиск, сетка из восьми плиток и три недавних файла.',
      tasksDesc: 'Квадратные иконки 44×44; активная задача подсвечена и отмечена бирюзовой чертой снизу, подписи скрыты.',
      trayDesc: 'Wi‑Fi, громкость и двухстрочные часы на правом острове; раскрывающийся центр управления.',
      density: 'Средняя · подписи скрыты', accent: 'Морская ночь, бирюза', start: 'Карточка-док', radius: '999 px',
      transfer: 'Painter: три fill_round_rect-капсулы с альфой 220–240, blur заменить мягкой тенью; базовый слой + 3 dirty-зоны.'
    },
    {
      id: '02', name: 'Классическая пристань', family: 'Полоса на всю ширину',
      desc: 'Узнаваемая панель RustOS: «Пуск» и поиск слева, подписанные задачи, трей справа.',
      tags: ['Во всю ширину', 'Подписи задач', 'Классика'],
      geometry: 'Нижняя полоса во всю ширину 54 px, радиус 0; логотип, «Пуск» 40 px, поле поиска 146 px, задачи занимают свободную середину, трей отделён линией.',
      startDesc: 'Светлое меню 378×400 над левой частью: закреплённые плитки, компактный ряд других приложений и недавние файлы.',
      tasksDesc: 'Классические подписанные кнопки с иконкой, активная — светлее и с бирюзовой полосой снизу.',
      trayDesc: 'Плотная группа Wi‑Fi, звук, батарея и двухстрочные часы; поповеры сохраняют светлую и тёмную темы.',
      density: 'Обычная · подписи задач', accent: 'Графит и бирюза', start: 'Классическое меню', radius: '8 px',
      transfer: 'Наиболее близок к gui/src/layout.rs: panel_rect + start_button + task_button_rect; расширить task_button до 72–112 px под подпись.'
    },
    {
      id: '03', name: 'Парчмент', family: 'Светлая панель',
      desc: 'Фарфоровая панель с тёплым янтарным акцентом и карточками задач, читаемая на светлом и тёмном фоне.',
      tags: ['Светлая тема', 'Карточки задач', 'Тёплый акцент'],
      geometry: 'Плашка с отступом 9 px по бокам и 10 px снизу, высота 56 px, радиус 15 px, поверхность #FCFDFF→#EDF3F8.',
      startDesc: 'Командный центр 540×390: тёмная боковая колонка с разделами, светлая область поиска, восемь плиток и список файлов.',
      tasksDesc: 'Белые карточки с тонкой рамкой и тенью; активная получает янтарную линию слева и усиленную тень.',
      trayDesc: 'Тёмные иконки трея на фарфоре, часы тёмным шрифтом; поповеры оформлены в светлой теме.',
      density: 'Обычная · контрастные подписи', accent: 'Фарфор, янтарь', start: 'Командный центр', radius: '19 px',
      transfer: 'Готовые светлые токены theme::MENU_*, ACCENT_LIGHT, FM_DIR; добавить PANEL_LIGHT_TOP/BOTTOM, PANEL_INK и тень 2–3 px.'
    },
    {
      id: '04', name: 'Маяк', family: 'Вертикальный рельс',
      desc: 'Вертикальная станция у левого края и тонкая строка состояния внизу — максимум места окнам.',
      tags: ['Слева вертикально', 'Мини-строка', 'Плотная'],
      geometry: 'Вертикальный рельс 66 px на всю высоту слева; снизу от него тонкая строка состояния 27 px с рабочим столом и числом окон.',
      startDesc: 'Выпадающая панель 416×412 справа от рельса: крупный поиск, восемь приложений, два недавних файла и рабочая область.',
      tasksDesc: 'Вертикальные кнопки 42×39; активная выделена светлой заливкой и янтарным маркером слева.',
      trayDesc: 'Иконки сети, звука и батареи столбцом, ниже время и дата; поповер открывается справа от рельса.',
      density: 'Компактная по ширине', accent: 'Глубокий синий, янтарь', start: 'Боковая панель', radius: '13 px',
      transfer: 'Новая геометрия: panel_rect вертикальный, work_area сдвигается на 66 px вправо; обновить hit-test и menu_rect.'
    },
    {
      id: '05', name: 'Двухэтажная рубка', family: 'Двухрядная панель',
      desc: 'Верхняя строка поиска и часов, нижняя — задачи и управление; режим высокой информативности.',
      tags: ['Два ряда', 'Много данных', 'Широкая'],
      geometry: 'Плашка высотой 80 px с внутренней сеткой 2×3: верхний ряд — поиск и часы, нижний — бренд, «Пуск», широкие карточки задач; трей справа.',
      startDesc: 'Полноширинный командный лист 28em высотой: крупные плитки приложений слева, недавние файлы и быстрые действия справа.',
      tasksDesc: 'Широкие карточки 105×36 с иконкой, названием и строкой состояния; у активной бирюзовая верхняя грань и кнопка закрытия.',
      trayDesc: 'Часы в правом верхнем углу, иконки Wi‑Fi, звука и батареи в правом нижнем; поповер поднимается над двумя рядами.',
      density: 'Высокая · двухстрочные задачи', accent: 'Стеклянный синий', start: 'Командный лист', radius: '17 px',
      transfer: 'Требует PANEL_H = 80 и двух строк; расширить task_button до 105 px, хранить подпись и состояние в WindowManager.'
    },
    {
      id: '06', name: 'Аптекарский флакон', family: 'Три капсулы',
      desc: 'Центральная капсула задач и две мягкие пилюли по бокам с янтарной кнопкой «Пуск».',
      tags: ['Капсулы', 'Крупные иконки', 'Минимум текста'],
      geometry: 'Три капсулы высотой 48 px: слева маяк и янтарный «Пуск», в центре задачи, справа поиск, трей и короткое время.',
      startDesc: 'Лаунчпад 566×340 по центру: восемь крупных плиток с круглыми иконками и строка поиска сверху.',
      tasksDesc: 'Круглые кнопки 35×35 в полупрозрачной капсуле; активная становится светлой с янтарным кольцом.',
      trayDesc: 'Только Wi‑Fi и звук, часы без даты; поповер компактный, с тем же мягким скруглением.',
      density: 'Компактная · только иконки', accent: 'Тёмная вода, янтарь', start: 'Лаунчпад', radius: '999 px',
      transfer: 'Круглые кнопки: radius = side/2; для активной задачи инвертировать цвет и добавить янтарное кольцо.'
    },
    {
      id: '07', name: 'Штурманская сетка', family: 'Угловая панель',
      desc: 'Прямоугольные секции, технический моноширинный шрифт и янтарная вахтенная линия сверху.',
      tags: ['Угловая геометрия', 'Сегменты', 'Моно'],
      geometry: 'Полоса во всю ширину 56 px, радиус 0, верхняя линия 3 px #EFB05A; бренд, «Пуск», поиск, задачи и трей разделены вертикальными линейками.',
      startDesc: 'Навигатор 492×400 без скругления: командная строка, список из восьми приложений с клавишами 1–8 и колонка недавних файлов.',
      tasksDesc: 'Сегментные ячейки с моноширинными подписями, активная с янтарной линией сверху и видимым крестиком закрытия.',
      trayDesc: 'Каждая иконка и часы в собственной прямоугольной рамке; поповер угловой с янтарной кромкой.',
      density: 'Высокая · моноширинные метки', accent: 'Ночной синий, янтарь', start: 'Навигатор', radius: '0–3 px',
      transfer: 'Самый дешёвый по пикселям: прямоугольники без сглаживания; нужны моно-глифы и подпись 9–10 px.'
    },
    {
      id: '08', name: 'Стеклянная консоль', family: 'Тонкая стеклянная полоса',
      desc: 'Почти невидимая строка 35 px с задачами по центру и командной палитрой вместо обычного меню.',
      tags: ['Тонкая', 'По центру', 'Командная палитра'],
      geometry: 'Полоса 35 px у нижнего края, прозрачность 28–64%, размытие только в активном состоянии; логотип слева, задачи по центру, трей справа.',
      startDesc: 'Командная палитра 512 px в верхней трети: одно поле ввода и прокручиваемый список из восьми команд с подсказками.',
      tasksDesc: 'Лёгкие контурные иконки без плашек; активная задача получает светящуюся линию снизу.',
      trayDesc: 'Минимальные иконки и короткое время; поповер обычной высоты с полной информацией о сети и звуке.',
      density: 'Минимальная · палитра', accent: 'Прозрачное стекло, бирюза', start: 'Командная палитра', radius: '4 px',
      transfer: 'Размытие в RustOS дорого: заменить на 2–3 уровня альфа-слоя; палитра — отдельный list-виджет с фильтрацией.'
    },
    {
      id: '09', name: 'Приливная полоса', family: 'Контекстная панель',
      desc: 'Слева показывает активное окно, справа держит «Пуск» рядом с треем; на краю раскрывает быстрые действия.',
      tags: ['Контекст слева', 'Пуск справа', 'Умная строка'],
      geometry: 'Плашка 53 px с радиусом 16 px сверху, прижата к низу; слева контекст активного окна, далее поиск, задачи, трей и круглая кнопка «Пуск» справа.',
      startDesc: 'Выпадающая панель 454×400 у правого края: приветствие, поиск, три карточки «Продолжить» и восемь закреплённых приложений.',
      tasksDesc: 'Капсулы с иконками; у активной раскрывается подпись и появляется бирюзовая точка.',
      trayDesc: 'Компактный трей, дата и время с секундной сеткой; поповер поднимается над панелью.',
      density: 'Средняя · контекст + метка активной', accent: 'Морская волна', start: 'Панель справа', radius: '16 px',
      transfer: 'Нужен источник активного окна для левого блока; edge state — отдельный флаг Ui и +11 px к высоте.'
    },
    {
      id: '10', name: 'Маячная игла', family: 'Скрытый док + радиальный «Пуск»',
      desc: 'Док спрятан за нижним краем и появляется от касания края; «Пуск» раскрывается радиальным кругом.',
      tags: ['Автоскрытие', 'Радиальное меню', 'Минимум'],
      geometry: 'Скрытая пилюля по центру: 50 px высотой, появляется при входе курсора в нижнюю зону и остаётся открытой, пока открыто меню или трей.',
      startDesc: 'Радиальный лаунчпад 480 px: восемь приложений по кольцу вокруг маяка и поисковая строка под кругом.',
      tasksDesc: 'Круглые кнопки-маячки 36 px с тонким кольцом; активная светится бирюзовым.',
      trayDesc: 'Только две иконки и короткое время в скрытом доке; полный поповер доступен по клику.',
      density: 'Минимальная · автоскрытие', accent: 'Бирюзовое свечение', start: 'Радиальный лаунчпад', radius: '999 px',
      transfer: 'Самый сложный перенос: нужен таймер автоскрытия, горячая зона 6 px, позиционирование 8 радиальных кнопок и поиск под кругом.'
    }
  ];

  const APPS = {
    terminal: { name: 'Terminal', ru: 'Терминал', icon: 'terminal', dark: true, sub: 'Командная оболочка', cat: 'Система', size: '41×46' },
    files: { name: 'Files', ru: 'Файлы', icon: 'folder', dark: false, sub: 'Домашний каталог', cat: 'Файлы', size: '40×44' },
    browser: { name: 'Browser', ru: 'Браузер', icon: 'browser', dark: false, sub: 'Локальная сеть', cat: 'Сеть', size: '45×48' },
    editor: { name: 'Editor', ru: 'Редактор', icon: 'editor', dark: true, sub: 'Текст и заметки', cat: 'Работа', size: '43×46' },
    tasks: { name: 'Tasks', ru: 'Диспетчер задач', icon: 'tasks', dark: true, sub: 'Процессы и память', cat: 'Система', size: '43×48' },
    settings: { name: 'Settings', ru: 'Настройки', icon: 'settings', dark: false, sub: 'Экран, звук, сеть', cat: 'Система', size: '42×48' },
    exchange: { name: 'PC Exchange', ru: 'Обмен с ПК', icon: 'exchange', dark: true, sub: 'Общая папка', cat: 'Сеть', size: '42×46' },
    about: { name: 'About RustOS', ru: 'О системе', icon: 'about', dark: true, sub: 'RustOS 0.4.0', cat: 'Система', size: '35×42' }
  };

  const WINDOW_DEFAULTS = {
    terminal: { left: 7.8, top: 10.5, width: 40.8, height: 46.5 },
    files: { left: 46.2, top: 12.5, width: 40.2, height: 45.5 },
    browser: { left: 23, top: 15, width: 45, height: 48 },
    editor: { left: 20, top: 15, width: 43, height: 47 },
    tasks: { left: 31, top: 11, width: 41, height: 49 },
    settings: { left: 28, top: 13, width: 42, height: 48 },
    exchange: { left: 24, top: 14, width: 43, height: 47 },
    about: { left: 32, top: 17, width: 35, height: 44 }
  };

  const ICON_PATHS = {
    logo: '<path d="M12 2.3 16.7 9.6H7.3L12 2.3Z" fill="currentColor"/><path d="M12 3.2v5.9M9.9 6.8h4.2M3.6 13.8c2.7 0 2.7 2 5.5 2s2.7-2 5.5-2 2.8 2 5.8 2M3.6 18c2.7 0 2.7 2 5.5 2s2.7-2 5.5-2 2.8 2 5.8 2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
    search: '<circle cx="10.8" cy="10.8" r="6.3" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="m15.5 15.5 4.2 4.2" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>',
    terminal: '<rect x="2.8" y="4.2" width="18.4" height="15.6" rx="2.4" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="m7 9 3 3-3 3M12.5 15H17" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>',
    folder: '<path d="M2.8 7.2a2 2 0 0 1 2-2h5l2 2.2h7.4a2 2 0 0 1 2 2v7.4a2 2 0 0 1-2 2H4.8a2 2 0 0 1-2-2V7.2Z" fill="currentColor" fill-opacity=".22" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M3 10h18" fill="none" stroke="currentColor" stroke-width="1.5" opacity=".6"/>',
    browser: '<rect x="2.7" y="4" width="18.6" height="16" rx="2.6" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M3 8.2h18" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="12" cy="14" r="3.4" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8.7 14h6.6M12 10.7c1.8 1.8 1.8 4.8 0 6.6M12 10.7c-1.8 1.8-1.8 4.8 0 6.6" fill="none" stroke="currentColor" stroke-width="1.1"/>',
    editor: '<path d="M6 2.8h8l4 4v14.4H6V2.8Z" fill="currentColor" fill-opacity=".13" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M14 2.8v4h4M9 11h6M9 14.5h6M9 18h4" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>',
    tasks: '<path d="M4 20V11M9.3 20V5M14.7 20v-8M20 20V8" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/><path d="M2.8 20h18.4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>',
    settings: '<circle cx="12" cy="12" r="3.1" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M12 2.8v2.4M12 18.8v2.4M2.8 12h2.4M18.8 12h2.4M5.5 5.5l1.7 1.7M16.8 16.8l1.7 1.7M18.5 5.5l-1.7 1.7M7.2 16.8l-1.7 1.7" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/><circle cx="12" cy="12" r="7.1" fill="none" stroke="currentColor" stroke-width="1.5" opacity=".55"/>',
    exchange: '<path d="M4 8h14m0 0-3.2-3.2M18 8l-3.2 3.2M20 16H6m0 0 3.2 3.2M6 16l3.2-3.2" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>',
    about: '<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M12 10.6v6M12 7.2v.3" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>',
    wifi: '<path d="M3.3 9.4a12.4 12.4 0 0 1 17.4 0M6.4 12.7a7.8 7.8 0 0 1 11.2 0M9.5 16a3.5 3.5 0 0 1 5 0" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/><circle cx="12" cy="19.2" r="1.15" fill="currentColor"/>',
    volume: '<path d="M4 9.5h3.2L12 5.6v12.8l-4.8-3.9H4V9.5Z" fill="currentColor" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/><path d="M15.2 9.2a4 4 0 0 1 0 5.6M17.8 6.8a7.4 7.4 0 0 1 0 10.4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
    'volume-off': '<path d="M4 9.5h3.2L12 5.6v12.8l-4.8-3.9H4V9.5Z" fill="currentColor" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/><path d="m16 9.3 4.4 5.4M20.4 9.3 16 14.7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
    battery: '<rect x="2.8" y="7.2" width="16.4" height="9.6" rx="2" fill="none" stroke="currentColor" stroke-width="1.7"/><rect x="5" y="9.4" width="9.6" height="5.2" rx=".8" fill="currentColor"/><path d="M21 10.3v3.4" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>',
    bell: '<path d="M6.2 16.8V11a5.8 5.8 0 0 1 11.6 0v5.8l1.6 1.8H4.6l1.6-1.8ZM10 21h4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>',
    power: '<path d="M12 3v8M6.5 6.8a8 8 0 1 0 11 0" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>',
    grid: '<rect x="3.5" y="3.5" width="7" height="7" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.8"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.8"/><rect x="3.5" y="13.5" width="7" height="7" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.8"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.8"/>',
    close: '<path d="m6 6 12 12M18 6 6 18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>',
    min: '<path d="M5.5 12h13" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>',
    max: '<rect x="5" y="5" width="14" height="14" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.8"/>',
    restore: '<rect x="4.5" y="7.5" width="12" height="12" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M8 7.2V5.8a1.3 1.3 0 0 1 1.3-1.3h8.4a1.3 1.3 0 0 1 1.3 1.3v8.4a1.3 1.3 0 0 1-1.3 1.3h-1.4" fill="none" stroke="currentColor" stroke-width="1.7"/>',
    chevron: '<path d="m6.5 9.2 5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>',
    check: '<path d="m5 12.5 4.5 4.5L19 7" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>',
    star: '<path d="m12 3 2.7 5.6 6.2.9-4.5 4.3 1.1 6.2-5.5-3-5.5 3 1.1-6.2L3.1 9.5l6.2-.9L12 3Z" fill="currentColor" stroke="currentColor" stroke-width="1.1" stroke-linejoin="round"/>',
    'chevron-right': '<path d="m9 5.8 6.2 6.2L9 18.2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>',
    desktop: '<rect x="2.8" y="4" width="18.4" height="12.4" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8.5 20h7M12 16.5V20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
    back: '<path d="m14.2 6-6 6 6 6" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>',
    forward: '<path d="m9.8 6 6 6-6 6" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>',
    plus: '<path d="M12 5v14M5 12h14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>',
    calendar: '<rect x="3.5" y="5.3" width="17" height="15.2" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M3.5 9.7h17M8 3.2v4M16 3.2v4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
    home: '<path d="m3.2 11 8.8-7.4 8.8 7.4M5.3 9.6v10.2h13.4V9.6M9.7 19.8v-6h4.6v6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>',
    download: '<path d="M12 3.5v11.2m0 0 4-4m-4 4-4-4M4.5 17v2.8h15V17" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>',
    globe: '<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M3.4 12h17.2M12 3c2.5 2.6 2.5 15.4 0 18M12 3c-2.5 2.6-2.5 15.4 0 18" fill="none" stroke="currentColor" stroke-width="1.4"/>',
    sync: '<path d="M19.5 9A8 8 0 0 0 5.4 6.8L3.8 9M4.5 15a8 8 0 0 0 14.1 2.2l1.6-2.2M3.8 5.2V9h3.8M20.2 18.8V15h-3.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>',
    moon: '<path d="M20 14.2A8.4 8.4 0 0 1 9.8 4a8.4 8.4 0 1 0 10.2 10.2Z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>',
    display: '<rect x="2.8" y="4" width="18.4" height="12.4" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8.5 20h7M12 16.5V20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>',
    shield: '<path d="M12 2.8 19 5.5v6.1c0 4.3-2.8 7.7-7 9.6-4.2-1.9-7-5.3-7-9.6V5.5L12 2.8Z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="m8.8 12 2.2 2.2 4.2-4.4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>'
  };

  function icon(name, extra) {
    return '<svg class="ico ' + (extra || '') + '" aria-hidden="true"><use href="#ic-' + name + '"></use></svg>';
  }

  function buildSprite() {
    let s = '<svg class="icon-sprite" aria-hidden="true" focusable="false"><defs>';
    Object.keys(ICON_PATHS).forEach(function (key) {
      s += '<symbol id="ic-' + key + '" viewBox="0 0 24 24">' + ICON_PATHS[key] + '</symbol>';
    });
    return s + '</defs></svg>';
  }

  function isValidId(id) { return typeof id === 'string' && DESIGNS.some(function (d) { return d.id === id; }); }
  function designById(id) { return DESIGNS.find(function (d) { return d.id === id; }) || DESIGNS[0]; }
  function emptyComments() {
    const c = {};
    DESIGNS.forEach(function (d) { c[d.id] = ''; });
    return c;
  }
  function defaultFeedback() {
    return {
      schema: SCHEMA, version: VERSION, revision: 0, updatedAt: null, savedAt: null,
      activeDesign: '01', comments: emptyComments(), favorites: [], compare: [],
      selection: { designId: null, comment: '', confirmed: false, confirmedAt: null },
      mix: {
        sources: { base: null, start: null, tasks: null, tray: null },
        comment: '', confirmed: false, confirmedAt: null
      }
    };
  }

  function makeErr(errors) { const e = new Error(errors[0] || 'Некорректный JSON'); e.details = errors; return e; }
  function cleanText(v, field, errors, required) {
    if (v === undefined && !required) return '';
    if (typeof v !== 'string') { errors.push(field + ': ожидается строка'); return ''; }
    if (v.length > MAX_COMMENT) errors.push(field + ': больше ' + MAX_COMMENT + ' символов');
    return v;
  }
  function cleanTime(v, field, errors) {
    if (v === null || v === undefined || v === '') return null;
    if (typeof v !== 'string' || v.length > 40 || Number.isNaN(Date.parse(v))) { errors.push(field + ': некорректная дата ISO'); return null; }
    return v;
  }
  function isPlainObject(v) { return !!v && typeof v === 'object' && !Array.isArray(v); }

  function validateFeedback(raw) {
    const errors = [];
    if (!isPlainObject(raw)) return { ok: false, errors: ['Корень JSON должен быть объектом'], value: null };
    Object.keys(raw).forEach(function (key) {
      if (['schema', 'version', 'revision', 'updatedAt', 'savedAt', 'activeDesign', 'comments', 'favorites', 'compare', 'selection', 'mix'].indexOf(key) < 0) errors.push('Лишнее поле: ' + key);
    });
    if (raw.schema !== SCHEMA) errors.push('schema: ожидается ' + SCHEMA);
    if (raw.version !== VERSION) errors.push('version: ожидается ' + VERSION);
    const out = defaultFeedback();
    if (typeof raw.revision === 'number' && Number.isInteger(raw.revision) && raw.revision >= 0) out.revision = raw.revision;
    else if (raw.revision !== undefined) errors.push('revision: ожидается целое ≥ 0');
    out.updatedAt = cleanTime(raw.updatedAt, 'updatedAt', errors);
    out.savedAt = cleanTime(raw.savedAt, 'savedAt', errors);
    if (raw.activeDesign === undefined) out.activeDesign = '01';
    else if (isValidId(raw.activeDesign)) out.activeDesign = raw.activeDesign;
    else errors.push('activeDesign: неизвестный идентификатор');

    if (!isPlainObject(raw.comments)) errors.push('comments: ожидается объект с ключами 01–10');
    else {
      Object.keys(raw.comments).forEach(function (k) { if (!isValidId(k)) errors.push('comments: лишний ключ ' + k); });
      DESIGNS.forEach(function (d) {
        const v = raw.comments[d.id];
        if (v === undefined) out.comments[d.id] = '';
        else out.comments[d.id] = cleanText(v, 'comments.' + d.id, errors, false);
      });
    }
    function cleanIdList(v, field, maxLen) {
      if (v === undefined) return [];
      if (!Array.isArray(v)) { errors.push(field + ': ожидается массив'); return []; }
      const seen = new Set(); const res = [];
      v.forEach(function (id) {
        if (!isValidId(id)) { errors.push(field + ': неизвестный id'); return; }
        if (seen.has(id)) { errors.push(field + ': повтор id ' + id); return; }
        seen.add(id); res.push(id);
      });
      if (res.length > maxLen) errors.push(field + ': не более ' + maxLen + ' элементов');
      return res.slice(0, maxLen);
    }
    out.favorites = cleanIdList(raw.favorites, 'favorites', 10);
    out.compare = cleanIdList(raw.compare, 'compare', 4);

    if (!isPlainObject(raw.selection)) errors.push('selection: ожидается объект');
    else {
      const s = raw.selection;
      Object.keys(s).forEach(function (key) { if (['designId', 'comment', 'confirmed', 'confirmedAt'].indexOf(key) < 0) errors.push('selection: лишнее поле ' + key); });
      if (s.designId === null || s.designId === undefined) out.selection.designId = null;
      else if (isValidId(s.designId)) out.selection.designId = s.designId;
      else errors.push('selection.designId: неизвестный id');
      out.selection.comment = cleanText(s.comment, 'selection.comment', errors, false);
      if (typeof s.confirmed !== 'boolean') errors.push('selection.confirmed: ожидается boolean');
      else out.selection.confirmed = s.confirmed;
      out.selection.confirmedAt = cleanTime(s.confirmedAt, 'selection.confirmedAt', errors);
      if (out.selection.confirmed && !out.selection.designId) errors.push('selection: подтверждение без выбранного варианта');
      if (out.selection.confirmed && !out.selection.confirmedAt) errors.push('selection.confirmedAt: обязательно при подтверждении');
      if (!out.selection.confirmed) out.selection.confirmedAt = null;
    }

    if (!isPlainObject(raw.mix)) errors.push('mix: ожидается объект');
    else {
      const m = raw.mix;
      Object.keys(m).forEach(function (key) { if (['sources', 'comment', 'confirmed', 'confirmedAt'].indexOf(key) < 0) errors.push('mix: лишнее поле ' + key); });
      if (!isPlainObject(m.sources)) errors.push('mix.sources: ожидается объект');
      else {
        Object.keys(m.sources).forEach(function (key) { if (MIX_KEYS.indexOf(key) < 0) errors.push('mix.sources: лишнее поле ' + key); });
        MIX_KEYS.forEach(function (key) {
          const id = m.sources[key];
          if (id === null || id === undefined) out.mix.sources[key] = null;
          else if (isValidId(id)) out.mix.sources[key] = id;
          else errors.push('mix.sources.' + key + ': неизвестный id');
        });
      }
      out.mix.comment = cleanText(m.comment, 'mix.comment', errors, false);
      if (typeof m.confirmed !== 'boolean') errors.push('mix.confirmed: ожидается boolean');
      else out.mix.confirmed = m.confirmed;
      out.mix.confirmedAt = cleanTime(m.confirmedAt, 'mix.confirmedAt', errors);
      if (out.mix.confirmed) {
        const ids = MIX_KEYS.map(function (k) { return out.mix.sources[k]; });
        if (ids.some(function (id) { return !id; })) errors.push('mix: для подтверждения заполните все четыре источника');
        else if (new Set(ids).size < 3) errors.push('mix: нужны минимум 3 разные композиции');
        if (!out.mix.confirmedAt) errors.push('mix.confirmedAt: обязательно при подтверждении');
      } else out.mix.confirmedAt = null;
    }
    return { ok: errors.length === 0, errors: errors, value: errors.length ? null : out };
  }

  function clone(v) { return JSON.parse(JSON.stringify(v)); }
  function nowIso() { return new Date().toISOString(); }
  function mixUniqueCount(sources) {
    const ids = MIX_KEYS.map(function (k) { return sources[k]; }).filter(Boolean);
    return new Set(ids).size;
  }
  function mixIsComplete(sources) { return MIX_KEYS.every(function (k) { return isValidId(sources[k]); }); }
  function mixIsValid(sources) { return mixIsComplete(sources) && mixUniqueCount(sources) >= 3; }

  function readLocal() {
    try {
      const raw = localStorage.getItem(STORAGE_KEY);
      if (!raw) return null;
      const env = JSON.parse(raw);
      if (!isPlainObject(env)) return null;
      const checked = validateFeedback(env.feedback);
      if (!checked.ok) return { corrupt: true };
      return {
        feedback: checked.value,
        pendingSync: !!env.pendingSync,
        baseEtag: typeof env.baseEtag === 'string' ? env.baseEtag : 'none',
        baseRevision: Number.isInteger(env.baseRevision) ? env.baseRevision : 0,
        savedLocallyAt: env.savedLocallyAt || null,
        corrupt: false
      };
    } catch (e) { return { corrupt: true }; }
  }
  function writeLocal(pendingSync, force) {
    try {
      const env = {
        feedback: state.feedback,
        pendingSync: pendingSync === undefined ? true : !!pendingSync,
        baseEtag: state.meta.baseEtag || 'none',
        baseRevision: state.meta.baseRevision || 0,
        savedLocallyAt: nowIso()
      };
      localStorage.setItem(STORAGE_KEY, JSON.stringify(env));
      state.localSavedAt = env.savedLocallyAt;
      setLocalStatus('saved', 'Сохранено в браузере');
      return true;
    } catch (e) {
      setLocalStatus('error', 'localStorage недоступен');
      return false;
    }
  }

  const MONTHS_SHORT = ['янв', 'фев', 'мар', 'апр', 'мая', 'июн', 'июл', 'авг', 'сен', 'окт', 'ноя', 'дек'];
  const MONTHS_GEN = ['января', 'февраля', 'марта', 'апреля', 'мая', 'июня', 'июля', 'августа', 'сентября', 'октября', 'ноября', 'декабря'];
  const WEEKDAYS = ['Пн', 'Вт', 'Ср', 'Чт', 'Пт', 'Сб', 'Вс'];

  function pad2(n) { return n < 10 ? '0' + n : '' + n; }
  function timeText(d) { return pad2(d.getHours()) + ':' + pad2(d.getMinutes()); }
  function dateShort(d) { return d.getDate() + ' ' + MONTHS_SHORT[d.getMonth()]; }
  function dateLong(d) { return d.getDate() + ' ' + MONTHS_GEN[d.getMonth()] + ' ' + d.getFullYear(); }
  function dateFullWeekday(d) {
    const names = ['воскресенье', 'понедельник', 'вторник', 'среда', 'четверг', 'пятница', 'суббота'];
    return names[d.getDay()] + ', ' + dateLong(d);
  }
  function esc(v) {
    return String(v === undefined || v === null ? '' : v)
      .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
  }
  function appLabel(appId) {
    const a = APPS[appId];
    return (a.name + ' ' + a.ru + ' ' + a.sub + ' ' + a.cat).toLowerCase();
  }

  function createPreviewUI() {
    const wins = {};
    ['files', 'terminal', 'browser'].forEach(function (id, i) {
      const d = WINDOW_DEFAULTS[id];
      wins[id] = Object.assign({ open: true, min: id === 'browser', max: false, z: i + 1 }, d);
    });
    return {
      windows: wins, order: ['files', 'terminal', 'browser'], active: 'terminal', z: 4,
      startOpen: false, startQuery: '', overlay: null, edgeHot: false, forceEdge: false,
      system: { wifi: true, dnd: false, volume: 64 },
      termLines: [
        { kind: 'ok', text: 'RustOS 0.4.0 · Terminal' },
        { kind: 'dim', text: 'Демо-оболочка превью. Команды: help, about, date, clear.' }
      ],
      editorText: '# Заметка к панели\n\nПроверить высоту, читаемость подписей\nи поведение у нижнего края экрана.\n\n— команда RustOS'
    };
  }

  const FILE_ROWS = [
    { name: 'Desktop', kind: 'Папка', size: '—', dir: true },
    { name: 'Documents', kind: 'Папка', size: '—', dir: true },
    { name: 'Downloads', kind: 'Папка', size: '—', dir: true },
    { name: 'notes.txt', kind: 'Текст', size: '2,4 КБ', dir: false },
    { name: 'tide.png', kind: 'Изображение', size: '1,6 МБ', dir: false }
  ];
  const RECENTS = [
    { app: 'files', title: 'Отчёты', sub: 'Домашняя папка · 12 элементов', meta: 'сегодня', ico: 'folder', teal: false },
    { app: 'editor', title: 'notes.txt', sub: 'Редактор · 2,4 КБ', meta: '10 минут', ico: 'editor', teal: true },
    { app: 'terminal', title: 'Terminal', sub: 'Последняя сессия', meta: '26 минут', ico: 'terminal', teal: true }
  ];

  function renderTerminal(p) {
    let out = '<div class="app-term"><div class="term-output" data-term-output>';
    p.termLines.slice(-12).forEach(function (line) {
      out += '<div class="term-line ' + line.kind + '">' + esc(line.text) + '</div>';
    });
    out += '</div><form class="term-form" data-term-form autocomplete="off">' +
      '<span>rustos ~ %</span><input data-term-input aria-label="Команда терминала" placeholder="help" spellcheck="false">' +
      '</form></div>';
    return out;
  }

  function renderFiles() {
    let rows = '<button type="button" class="file-row is-head" tabindex="-1"><span>Имя</span><span>Тип</span><span>Размер</span></button>';
    FILE_ROWS.forEach(function (f, i) {
      rows += '<button type="button" class="file-row' + (f.dir ? ' is-dir' : '') + (i === 3 ? ' is-selected' : '') +
        '" data-file-row="' + esc(f.name) + '"><span class="file-name">' + icon(f.dir ? 'folder' : 'editor') +
        esc(f.name) + '</span><span>' + esc(f.kind) + '</span><span>' + esc(f.size) + '</span></button>';
    });
    return '<div class="app-files"><div class="file-tools">' +
      '<span class="file-tool">' + icon('back') + '</span><span class="file-tool">' + icon('forward') + '</span><span class="file-tool">' + icon('home') + '</span>' +
      '<span class="file-path">/home/user/Documents</span><span class="file-filter">Фильтр…</span></div>' +
      '<div class="file-main"><aside class="file-side">' +
      '<span class="is-on">' + icon('home') + 'Домашняя</span><span>' + icon('folder') + 'Документы</span><span>' + icon('download') + 'Загрузки</span><span>' + icon('desktop') + 'Рабочий стол</span>' +
      '</aside><div class="file-list">' + rows + '</div></div></div>';
  }

  function renderBrowser() {
    const cards = [['terminal', 'Terminal', 'Быстрый запуск оболочки'], ['files', 'Files', 'Домашний каталог'], ['about', 'About RustOS', 'Версия и сведения о системе'], ['settings', 'Settings', 'Экран, звук и сеть']];
    return '<div class="app-browser"><div class="browser-bar">' +
      '<span class="file-tool">' + icon('back') + '</span><span class="file-tool">' + icon('forward') + '</span><span class="file-tool">' + icon('sync') + '</span>' +
      '<span class="browser-url">rustos.local/start</span></div><div class="browser-page">' +
      '<div class="browser-hero"><div><b>Стартовая страница</b><span>Локальный портал RustOS · офлайн</span></div><span class="browser-pill">Соединение защищено</span></div>' +
      '<div class="browser-grid">' + cards.map(function (c) {
        return '<button type="button" class="browser-card" data-open-app="' + c[0] + '" data-app-label="' + esc(appLabel(c[0])) + '"><span class="bc-ico">' + icon(APPS[c[0]].icon) + '</span><span><b>' + c[1] + '</b><small>' + c[2] + '</small></span></button>';
      }).join('') + '</div></div></div>';
  }

  function renderEditor(p) {
    return '<div class="app-editor"><div class="editor-bar"><span class="editor-tab">notes.txt</span><span>UTF-8</span><span>Строк: ' + p.editorText.split('\n').length + '</span></div>' +
      '<textarea data-editor-area aria-label="Текст заметки" spellcheck="false">' + esc(p.editorText) + '</textarea></div>';
  }

  function renderTasksApp() {
    const procs = [['explorer.exe', '1,8%', '42 МБ'], ['terminal.elf', '0,6%', '18 МБ'], ['browser.elf', '3,2%', '96 МБ'], ['shell-ui', '0,2%', '14 МБ']];
    return '<div class="app-tasks"><div class="task-stats">' +
      '<div class="task-stat"><small>Процессор</small><b>7%</b></div><div class="task-stat"><small>Память</small><b>1,4 / 4 ГБ</b></div><div class="task-stat"><small>Процессов</small><b>12</b></div></div>' +
      '<svg class="task-graph" viewBox="0 0 300 60" preserveAspectRatio="none" aria-hidden="true"><polyline points="0,44 18,40 34,46 52,32 68,38 86,25 104,34 120,30 138,40 154,22 172,29 190,18 208,30 224,26 244,35 262,21 280,27 300,19"/></svg>' +
      procs.map(function (pr) { return '<div class="task-proc"><b>' + pr[0] + '</b><span>' + pr[1] + '</span><span>' + pr[2] + '</span></div>'; }).join('') +
      '</div>';
  }

  function renderSettingsApp(p) {
    return '<div class="app-settings"><div class="settings-grid">' +
      '<button type="button" class="settings-tile" data-sys-toggle="wifi" aria-pressed="' + p.system.wifi + '"><span class="st-ico">' + icon('wifi') + '</span><span><b>Сеть</b><small>' + (p.system.wifi ? 'RustOS-5G · подключено' : ' Wi-Fi выключен') + '</small></span></button>' +
      '<button type="button" class="settings-tile" data-sys-toggle="dnd" aria-pressed="' + p.system.dnd + '"><span class="st-ico">' + icon('bell') + '</span><span><b>Уведомления</b><small>' + (p.system.dnd ? 'Не беспокоить' : 'Включены') + '</small></span></button>' +
      '<div class="settings-tile"><span class="st-ico">' + icon('volume') + '</span><span><b>Звук</b><small>Громкость ' + p.system.volume + '%</small></span></div>' +
      '<div class="settings-tile"><span class="st-ico">' + icon('display') + '</span><span><b>Экран</b><small>1280 × 720 · 100%</small></span></div>' +
      '<div class="settings-tile"><span class="st-ico">' + icon('moon') + '</span><span><b>Оформление</b><small>Тёмная тема · Прилив</small></span></div>' +
      '<div class="settings-tile"><span class="st-ico">' + icon('shield') + '</span><span><b>Питание</b><small>Батарея 86% · сбалансировано</small></span></div>' +
      '</div></div>';
  }

  function renderAboutApp() {
    return '<div class="app-about"><div class="about-top"><span class="about-mark">' + icon('logo') + '</span><span><b>RustOS 0.4.0</b><span>Рабочий стол «Прилив» · x86_64</span></span></div>' +
      '<div class="about-row"><span>Ядро и композитор</span><b>Rust · UEFI / no_std</b></div>' +
      '<div class="about-row"><span>Экран</span><b>1280 × 720, 32-bit RGB</b></div>' +
      '<div class="about-row"><span>Интерфейс</span><b>rustos-gui + shell-ui</b></div>' +
      '<div class="about-row"><span>Сборка</span><b>0.4.0 · 24.12.2026</b></div>' +
      '<div class="about-row"><span>Лицензия</span><b>Учебный проект RustOS</b></div></div>';
  }

  function renderExchangeApp() {
    const files = [['Отчёты', 'папка · 4 элемента'], ['README.txt', '2,1 КБ'], ['layout.png', '184 КБ'], ['demo.exe', '48 КБ']];
    return '<div class="app-exchange"><div class="exchange-sync">' + icon('sync') + '<span><b>Общая папка подключена</b><small>Только чтение · 4 объекта · SHA-256 проверен</small></span></div>' +
      files.map(function (f) { return '<div class="exchange-row"><span>' + icon(f[0] === 'Отчёты' ? 'folder' : 'editor') + f[0] + '</span><small>' + f[1] + '</small></div>'; }).join('') + '</div>';
  }

  function renderAppBody(appId, p) {
    if (appId === 'terminal') return renderTerminal(p);
    if (appId === 'files') return renderFiles();
    if (appId === 'browser') return renderBrowser();
    if (appId === 'editor') return renderEditor(p);
    if (appId === 'tasks') return renderTasksApp();
    if (appId === 'settings') return renderSettingsApp(p);
    if (appId === 'exchange') return renderExchangeApp();
    return renderAboutApp();
  }

  function renderWindow(appId, p, baseId) {
    const w = p.windows[appId];
    if (!w || !w.open) return '';
    const a = APPS[appId];
    const active = p.active === appId && !w.min;
    const classes = ['rwin', 'win-' + appId, 'tb-pos-' + (baseId === '04' ? 'rail' : 'base')];
    if (a.dark) classes.push('is-app-dark');
    if (active) classes.push('is-active'); else classes.push('is-inactive');
    if (w.min) classes.push('is-minimized');
    if (w.max) classes.push('is-maximized');
    const style = 'left:' + w.left + '%;top:' + w.top + '%;width:' + w.width + '%;height:' + w.height + '%;z-index:' + w.z;
    return '<section class="' + classes.join(' ') + '" data-window="' + appId + '" style="' + style + '" aria-label="Окно ' + a.name + '">' +
      '<header class="rwin-title" data-drag-handle="' + appId + '">' +
      '<span class="rwin-app-ico">' + icon(a.icon) + '</span><span class="rwin-title-text">' + a.name + '</span><span class="rwin-title-tag">' + a.cat + '</span>' +
      '<div class="rwin-actions"><button type="button" class="rwin-act" data-win-action="min" data-app="' + appId + '" aria-label="Свернуть ' + a.name + '" title="Свернуть">' + icon('min') + '</button>' +
      '<button type="button" class="rwin-act" data-win-action="max" data-app="' + appId + '" aria-label="' + (w.max ? 'Восстановить' : 'Развернуть') + ' ' + a.name + '" title="' + (w.max ? 'Восстановить' : 'Развернуть') + '">' + icon(w.max ? 'restore' : 'max') + '</button>' +
      '<button type="button" class="rwin-act" data-win-action="close" data-app="' + appId + '" aria-label="Закрыть ' + a.name + '" title="Закрыть">' + icon('close') + '</button></div>' +
      '</header><div class="rwin-body">' + renderAppBody(appId, p) + '</div></section>';
  }

  function renderTasks(tasksId, p) {
    let out = '<div class="task-group tk-' + tasksId + '" role="group" aria-label="Открытые приложения">';
    let count = 0;
    p.order.forEach(function (id) {
      const w = p.windows[id];
      if (!w || !w.open) return;
      count++;
      const a = APPS[id];
      const active = p.active === id && !w.min;
      const cls = 'task-item task-app-' + id + (active ? ' is-active' : '') + (w.min ? ' is-minimized' : '');
      const sub = active ? 'Активно' : (w.min ? 'Свёрнуто' : 'Открыто');
      out += '<div class="' + cls + '"><button type="button" class="task-btn" data-action="task" data-app="' + id +
        '" aria-label="' + a.name + (w.min ? ', свернуть/восстановить' : ', переключиться') + '" aria-pressed="' + active + '" title="' + a.name + (w.min ? ' · свёрнуто' : '') + '">' +
        '<span class="task-ico">' + icon(a.icon) + '</span><span class="task-label">' + a.name + '</span><span class="task-sub">' + sub + '</span></button>' +
        '<button type="button" class="task-x" data-action="task-close" data-app="' + id + '" aria-label="Закрыть ' + a.name + '" title="Закрыть">' + icon('close') + '</button></div>';
    });
    if (!count) out += '<span class="task-empty">Нет открытых окон</span>';
    return out + '</div>';
  }

  function renderBrand(baseId) {
    if (baseId === '01' || baseId === '04' || baseId === '06' || baseId === '10') {
      return '<span class="brand-lock" title="RustOS">' + icon('logo') + '<span class="sr">RustOS</span></span>';
    }
    if (baseId === '07') return '<span class="brand-lock">' + icon('logo') + '<b>RustOS</b></span>';
    if (baseId === '08') return '<span class="brand-lock">' + icon('logo') + '<b>RustOS</b></span>';
    if (baseId === '05') return '<span class="brand-lock">' + icon('logo') + '<span><b>RustOS</b><small>Рабочая станция</small></span></span>';
    if (baseId === '03') return '<span class="brand-lock">' + icon('logo') + '<span><b>RustOS</b><small>Тихая гавань</small></span></span>';
    return '<span class="brand-lock">' + icon('logo') + '<b>RustOS</b></span>';
  }

  function renderStartButton(baseId, open) {
    const label = ['01', '06', '10'].indexOf(baseId) >= 0 ? '' : '<span class="start-label">Пуск</span>';
    return '<button type="button" class="start-btn" data-action="toggle-start" aria-label="Открыть меню Пуск" aria-expanded="' + !!open + '" title="Пуск (Ctrl+Esc)">' +
      icon('logo') + label + '</button>';
  }

  function renderSearch(trayId) {
    const cfg = {
      '01': ['Поиск', ''],
      '02': ['Поиск', 'Ctrl+K'],
      '03': ['Найти приложение…', 'Ctrl K'],
      '04': ['Поиск', ''],
      '05': ['Поиск приложений, файлов и команд…', 'Ctrl+K'],
      '06': ['Найти', ''],
      '07': ['Поиск', '/'],
      '08': ['Поиск', ''],
      '09': ['Найти', ''],
      '10': ['Поиск', '']
    };
    const c = cfg[trayId] || cfg['01'];
    return '<button type="button" class="search-trigger se-' + trayId + '" data-action="open-search" aria-label="Поиск приложений и файлов" title="Поиск (Ctrl+K)">' +
      icon('search') + '<span class="search-label">' + c[0] + '</span>' + (c[1] ? '<kbd>' + c[1] + '</kbd>' : '') + '</button>';
  }

  function trayIconSet(trayId) {
    const sets = {
      '01': ['wifi', 'volume'], '02': ['wifi', 'volume', 'battery'], '03': ['wifi', 'volume', 'battery'],
      '04': ['wifi', 'volume', 'battery'], '05': ['wifi', 'volume', 'battery', 'bell'],
      '06': ['wifi', 'volume'], '07': ['wifi', 'volume', 'battery'], '08': ['wifi', 'volume'],
      '09': ['wifi', 'volume', 'bell'], '10': ['wifi', 'volume']
    };
    return sets[trayId] || sets['01'];
  }

  function renderTray(trayId, p, now) {
    const set = trayIconSet(trayId);
    let icons = '';
    set.forEach(function (key) {
      if (key === 'wifi') {
        icons += '<button type="button" class="tray-btn' + (!p.system.wifi ? ' is-off' : '') + '" data-action="toggle-tray" data-tray-focus="wifi" aria-label="Сеть: ' +
          (p.system.wifi ? 'RustOS-5G подключено' : 'Wi-Fi выключен') + '" title="Сеть">' + icon('wifi') + '</button>';
      } else if (key === 'volume') {
        const muted = p.system.volume === 0;
        icons += '<button type="button" class="tray-btn' + (muted ? ' is-off' : '') + '" data-action="toggle-tray" data-tray-focus="volume" aria-label="Громкость ' +
          p.system.volume + '%" title="Громкость ' + p.system.volume + '%">' + icon(muted ? 'volume-off' : 'volume') + '</button>';
      } else if (key === 'battery') {
        icons += '<button type="button" class="tray-btn" data-action="toggle-tray" data-tray-focus="power" aria-label="Батарея 86%" title="Батарея 86%">' + icon('battery') + '</button>';
      } else {
        icons += '<button type="button" class="tray-btn' + (p.system.dnd ? ' is-off' : '') + '" data-action="toggle-tray" data-tray-focus="dnd" aria-label="Уведомления: ' +
          (p.system.dnd ? 'не беспокоить' : 'включены') + '" title="Уведомления">' + icon('bell') + '</button>';
      }
    });
    return '<div class="tray-group tr-' + trayId + '"><div class="tray-icons">' + icons + '</div>' +
      '<button type="button" class="clock-btn" data-action="toggle-clock" aria-label="Часы и календарь: ' + timeText(now) + ', ' + dateLong(now) + '" title="Календарь">' +
      '<b data-clock-time>' + timeText(now) + '</b><small data-clock-date>' + dateShort(now) + '</small></button></div>';
  }

  function calendarHtml(now) {
    const y = now.getFullYear(), m = now.getMonth(), today = now.getDate();
    const firstDow = (new Date(y, m, 1).getDay() + 6) % 7;
    const days = new Date(y, m + 1, 0).getDate();
    const prevDays = new Date(y, m, 0).getDate();
    let cells = WEEKDAYS.map(function (d) { return '<span class="is-dow">' + d + '</span>'; }).join('');
    for (let i = firstDow - 1; i >= 0; i--) cells += '<span class="is-out">' + (prevDays - i) + '</span>';
    for (let d = 1; d <= days; d++) cells += '<span' + (d === today ? ' class="is-today"' : '') + '>' + d + '</span>';
    const total = firstDow + days;
    const tail = (7 - (total % 7)) % 7;
    for (let i = 1; i <= tail; i++) cells += '<span class="is-out">' + i + '</span>';
    return '<div class="cal-grid">' + cells + '</div>';
  }

  function renderPopover(p, trayId, now) {
    if (!p.overlay) return '';
    if (p.overlay === 'tray') {
      const sys = p.system;
      return '<div class="popover-layer"><div class="popover-scrim" data-action="close-overlay"></div>' +
        '<div class="tray-pop tr-' + trayId + '" role="dialog" aria-label="Центр управления">' +
        '<div class="pop-head"><b>Центр управления</b><span>RustOS 0.4 · 24 дек</span></div>' +
        '<div class="tray-tiles">' +
        '<button type="button" class="tray-tile" data-action="toggle-wifi" aria-pressed="' + sys.wifi + '"><span class="tt-ico">' + icon('wifi') + '</span><span><b>Wi‑Fi</b><small>' + (sys.wifi ? 'RustOS-5G · подключено' : 'Отключено') + '</small></span></button>' +
        '<button type="button" class="tray-tile" data-action="toggle-dnd" aria-pressed="' + sys.dnd + '"><span class="tt-ico">' + icon('bell') + '</span><span><b>Не беспокоить</b><small>' + (sys.dnd ? 'Уведомления скрыты' : 'Уведомления включены') + '</small></span></button>' +
        '</div>' +
        '<label class="volume-row">' + icon(sys.volume === 0 ? 'volume-off' : 'volume') + '<span>Громкость</span>' +
        '<input type="range" min="0" max="100" step="1" value="' + sys.volume + '" data-volume aria-label="Громкость">' +
        '<output data-volume-out>' + sys.volume + '%</output></label>' +
        '<div class="pop-foot"><span>Батарея 86% · 3 устройства</span><button type="button" data-action="close-overlay">Готово</button></div></div></div>';
    }
    return '<div class="popover-layer"><div class="popover-scrim" data-action="close-overlay"></div>' +
      '<div class="clock-pop tr-' + trayId + '" role="dialog" aria-label="Календарь">' +
      '<div class="pop-head"><b>' + dateLong(now) + '</b><span>' + timeText(now) + '</span></div>' +
      '<p class="clock-date">' + dateFullWeekday(now) + '</p>' + calendarHtml(now) +
      '<div class="pop-foot"><span><kbd>Esc</kbd> закрыть</span><button type="button" data-action="close-overlay">Сегодня</button></div></div></div>';
  }

  function searchBox(p, placeholder, kbd) {
    return '<label class="sm-search">' + icon('search') +
      '<input class="start-search-input" type="text" autocomplete="off" spellcheck="false" placeholder="' + esc(placeholder) +
      '" aria-label="Поиск приложений и файлов" value="' + esc(p.startQuery) + '">' +
      (kbd ? '<kbd>' + esc(kbd) + '</kbd>' : '') + '</label>';
  }
  function emptyBlock() {
    return '<div class="sm-empty" hidden>Ничего не найдено. Попробуйте «Terminal», «Files» или «Настройки».</div>';
  }
  function sectionHead(title, meta) {
    return '<div class="sm-section-head"><span>' + title + '</span><span>' + meta + '</span></div>';
  }
  function tileBtn(appId, extraClass) {
    const a = APPS[appId];
    return '<button type="button" class="sm-tile ' + (extraClass || '') + '" data-open-app="' + appId + '" data-app-label="' + esc(appLabel(appId)) + '">' +
      '<span class="tile-ico">' + icon(a.icon) + '</span><b>' + a.name + '</b><small>' + a.sub + '</small></button>';
  }
  function recentBtn(r, extraClass) {
    return '<button type="button" class="sm-recent ' + (extraClass || '') + '" data-open-app="' + r.app + '" data-app-label="' + esc(appLabel(r.app) + ' ' + r.title + ' ' + r.sub) + '">' +
      '<span class="r-ico' + (r.teal ? ' is-teal' : '') + '">' + icon(r.ico) + '</span>' +
      '<span class="r-copy"><b>' + r.title + '</b><small>' + r.sub + '</small></span><span class="r-meta">' + r.meta + '</span></button>';
  }
  function listAppBtn(appId, index) {
    const a = APPS[appId];
    return '<button type="button" class="sm-list-app" data-open-app="' + appId + '" data-app-label="' + esc(appLabel(appId)) + '">' +
      '<kbd>' + (index + 1) + '</kbd><span class="la-ico">' + icon(a.icon) + '</span><b>' + a.name + '</b></button>';
  }
  function cmdRow(appId) {
    const a = APPS[appId];
    return '<button type="button" class="sm-cmd-row" data-open-app="' + appId + '" data-app-label="' + esc(appLabel(appId)) + '">' +
      '<span class="cmd-ico">' + icon(a.icon) + '</span><span class="cmd-copy"><b>' + a.name + '</b><small>' + a.ru + ' · ' + a.sub + '</small></span><kbd>' + a.cat + '</kbd></button>';
  }
  function smFoot(left, right) { return '<div class="sm-foot"><span>' + left + '</span><span>' + right + '</span></div>'; }

  function renderStart(startId, p, now) {
    const openCount = p.order.filter(function (id) { return p.windows[id] && p.windows[id].open; }).length;
    const t = timeText(now), dShort = dateShort(now);
    const allTiles = APP_ORDER.map(function (id) { return tileBtn(id); }).join('');
    let inner = '';

    if (startId === '01') {
      inner = '<div class="sm-top"><div><span>Рабочий стол RustOS</span><h3>Что открыть?</h3></div><span class="sm-badge">' + t + ' · 0.4</span></div>' +
        searchBox(p, 'Поиск приложений и файлов', 'Ctrl K') +
        '<div class="menu-section">' + sectionHead('Приложения', '8') + '<div class="sm-tiles">' + allTiles + '</div></div>' +
        '<div class="menu-section">' + sectionHead('Недавние', '3') + '<div class="sm-recents">' + RECENTS.map(function (r) { return recentBtn(r); }).join('') + '</div></div>' +
        emptyBlock() +
        smFoot('<b>8</b> приложений · <b>3</b> недавних', 'RustOS 0.4');
    } else if (startId === '02') {
      const pinned = ['terminal', 'files', 'browser', 'settings'].map(function (id) { return tileBtn(id); }).join('');
      const more = ['editor', 'tasks', 'exchange', 'about'].map(function (id) { return tileBtn(id, 'is-compact'); }).join('');
      inner = '<div class="sm-win-head">' + icon('logo') + '<b>RustOS</b><small>Пуск · версия 0.4</small></div>' +
        '<div class="sm-body">' + searchBox(p, 'Найти приложение или файл…', 'Ctrl K') +
        '<div class="menu-section">' + sectionHead('Закреплено', '4') + '<div class="sm-tiles">' + pinned + '</div><div class="sm-more">' + more + '</div></div>' +
        '<div class="menu-section">' + sectionHead('Недавние', '3') + '<div class="sm-recents">' + RECENTS.map(function (r) { return recentBtn(r); }).join('') + '</div></div>' +
        emptyBlock() + smFoot('<b>Рабочий стол 1</b> · ' + openCount + ' окна', 'RustOS 0.4.0') + '</div>';
    } else if (startId === '03') {
      inner = '<div class="sm-layout"><aside class="sm-side">' +
        '<span class="brand-lock">' + icon('logo') + '<span><b>RustOS</b><small>Командный центр</small></span></span>' +
        '<div class="sm-side-links"><span class="is-on">' + icon('grid') + 'Приложения</span><span>' + icon('calendar') + 'Недавние</span><span>' + icon('desktop') + 'Рабочие столы</span><span>' + icon('settings') + 'Настройки</span></div>' +
        '<div class="sm-side-quote"><b>Рабочий стол 1</b>' + openCount + ' окна открыто<br>64% памяти свободно<br>RustOS 0.4.0 · x86_64</div></aside>' +
        '<div class="sm-main"><div class="sm-main-head"><div><span>Центр команд</span><h3>Добро пожаловать</h3></div><span class="warm-tag">' + dShort + ' · ' + t + '</span></div>' +
        searchBox(p, 'Найти приложение, файл или действие…', 'Ctrl K') +
        '<div class="menu-section">' + sectionHead('Приложения', '8') + '<div class="sm-tiles">' + allTiles + '</div></div>' +
        '<div class="menu-section">' + sectionHead('Недавние', '3') + '<div class="sm-recents">' + RECENTS.map(function (r) { return recentBtn(r); }).join('') + '</div></div>' +
        emptyBlock() + smFoot('<b>' + openCount + ' окна</b> · Рабочий стол 1', 'RustOS 0.4') + '</div></div>';
    } else if (startId === '04') {
      inner = '<div class="sm-top"><div><span>Меню Пуск</span><h3>Все приложения</h3></div><span class="sm-count">8 / 8</span></div>' +
        searchBox(p, 'Поиск приложений…', 'Ctrl K') +
        '<div class="menu-section">' + sectionHead('Приложения', '8') + '<div class="sm-tiles">' + allTiles + '</div></div>' +
        '<div class="menu-section">' + sectionHead('Недавние', '2') + '<div class="sm-recents">' + RECENTS.slice(0, 2).map(function (r) { return recentBtn(r); }).join('') + '</div></div>' +
        emptyBlock() + smFoot('<span>Рабочий стол 1 · <b>' + openCount + ' окна</b></span>', 'Версия 0.4');
    } else if (startId === '05') {
      inner = '<div class="sm-sheet-grid"><div class="sm-main">' +
        '<div class="sm-top"><div><span>Командный центр</span><h3>Что делаем?</h3></div><span class="sm-shift">Ctrl+K поиск</span></div>' +
        searchBox(p, 'Поиск приложений, файлов и команд…', 'Ctrl K') +
        '<div class="menu-section">' + sectionHead('Приложения', '8') + '<div class="sm-tiles">' + allTiles + '</div></div>' +
        emptyBlock() + '</div><aside class="sm-aside">' +
        '<div class="sm-aside-title"><span>Недавние</span><span>3 объекта</span></div>' +
        '<div class="sm-recents">' + RECENTS.map(function (r) { return recentBtn(r); }).join('') + '</div>' +
        '<div class="sm-quick"><span><b>8</b>приложений</span><span><b>' + openCount + '</b>окна</span><span><b>' + p.system.volume + '%</b>звук</span></div>' +
        smFoot('<b>Рабочий стол 1</b>', 'RustOS 0.4') + '</aside></div>';
    } else if (startId === '06') {
      inner = '<div class="sm-head"><b>Все приложения</b><span>Запуск в один клик</span></div>' +
        searchBox(p, 'Найти приложение…', '/') +
        '<div class="menu-section"><div class="sm-tiles">' + allTiles + '</div></div>' +
        emptyBlock() +
        '<div class="sm-foot"><span><b>8</b> приложений</span><span><b>' + openCount + '</b> окна открыто</span><span>RustOS 0.4</span></div>';
    } else if (startId === '07') {
      inner = '<div class="sm-cmd-head"><b>RustOS</b><span>/ ПУСК / НАВИГАТОР</span><span>0.4 · 8 ПРИЛОЖЕНИЙ</span></div>' +
        '<div class="sm-command-layout"><div class="sm-list-col">' +
        searchBox(p, 'Поиск команд…', '/') +
        '<div class="sm-app-list">' + APP_ORDER.map(function (id, i) { return listAppBtn(id, i); }).join('') + '</div></div>' +
        '<div class="sm-side-col">' + sectionHead('Недавние', '3') +
        '<div class="sm-recents">' + RECENTS.map(function (r) { return recentBtn(r); }).join('') + '</div>' +
        '<div class="sm-sysrow"><span><b>' + openCount + '</b>окна</span><span><b>' + p.system.volume + '%</b>звук</span><span><b>86%</b>батарея</span></div>' +
        emptyBlock() + smFoot('<span>Enter — открыть</span>', '<span>Esc — закрыть</span>') + '</div></div>';
    } else if (startId === '08') {
      inner = searchBox(p, 'Введите команду или приложение…', 'Ctrl K') +
        '<div class="sm-palette-label"><span>Все команды · 8</span><span>Enter — открыть</span></div>' +
        '<div class="sm-command-list">' + APP_ORDER.map(cmdRow).join('') + '</div>' + emptyBlock() +
        '<div class="sm-palette-foot"><span><b>↑↓</b> выбрать</span><span><b>Enter</b> открыть</span><span><b>Esc</b> закрыть</span><span><b>Ctrl+K</b> поиск</span></div>';
    } else if (startId === '09') {
      inner = '<div class="sm-top"><div><span>Пуск · Прилив</span><h3>Что продолжить?</h3></div><span class="sm-today">' + dShort + ' · ' + t + '</span></div>' +
        searchBox(p, 'Поиск приложений и файлов…', 'Ctrl K') +
        '<div class="menu-section">' + sectionHead('Продолжить', '3') + '<div class="sm-suggest">' + RECENTS.map(function (r) { return recentBtn(r); }).join('') + '</div></div>' +
        '<div class="menu-section">' + sectionHead('Закреплено', '8') + '<div class="sm-tiles">' + allTiles + '</div></div>' +
        emptyBlock() + smFoot('<span><b>Рабочий стол 1</b> · ' + openCount + ' окна</span>', 'RustOS 0.4');
    } else {
      const radialApps = APP_ORDER.map(function (id) {
        const a = APPS[id];
        return '<button type="button" class="radial-app" data-open-app="' + id + '" data-app-label="' + esc(appLabel(id)) + '" aria-label="Открыть ' + a.name + '">' +
          '<span class="radial-ico">' + icon(a.icon) + '</span><b>' + a.name + '</b></button>';
      }).join('');
      inner = '<div class="radial-ring" aria-hidden="true"></div>' +
        '<div class="radial-core">' + icon('logo') + '<b>RustOS</b><small>8 приложений<br>0.4.0</small></div>' + radialApps + emptyBlock() +
        '<label class="sm-search radial-search">' + icon('search') +
        '<input class="start-search-input" type="text" autocomplete="off" spellcheck="false" placeholder="Найти приложение…" aria-label="Поиск приложений и файлов" value="' + esc(p.startQuery) + '"><kbd>Esc</kbd></label>';
    }
    return '<div class="start-menu sm-' + startId + '" role="dialog" aria-modal="true" aria-label="Меню Пуск">' + inner + '</div>';
  }

  function contextSlotHtml(p) {
    const active = p.active && p.windows[p.active] && p.windows[p.active].open && !p.windows[p.active].min ? APPS[p.active] : null;
    return '<div class="context-slot"><span class="context-ico">' + icon(active ? active.icon : 'desktop') +
      '</span><span class="context-copy"><small>Сейчас открыто</small><b>' + (active ? active.name : 'Рабочий стол') + '</b></span></div>';
  }

  function renderShell(baseId, parts, p, now, trayId) {
    const brand = '<div class="brand-slot">' + parts.brand + '</div>';
    const start = '<div class="start-slot">' + parts.start + '</div>';
    const search = '<div class="search-slot">' + parts.search + '</div>';
    const tasks = '<div class="tasks-slot">' + parts.tasks + '</div>';
    const tray = '<div class="tray-slot">' + parts.tray + '</div>';
    if (baseId === '01') {
      return '<div class="panel p-01" role="toolbar" aria-label="Панель задач">' +
        '<div class="dock-island l">' + brand + start + search + '</div>' +
        '<div class="dock-island m">' + tasks + '</div><div class="dock-island r">' + tray + '</div></div>';
    }
    if (baseId === '02') return '<div class="panel p-02" role="toolbar" aria-label="Панель задач">' + brand + start + search + tasks + tray + '</div>';
    if (baseId === '03') return '<div class="panel p-03" role="toolbar" aria-label="Панель задач">' + brand + start + search + tasks + tray + '</div>';
    if (baseId === '04') {
      return '<aside class="panel p-04" role="toolbar" aria-label="Вертикальная панель задач">' + brand + start + search + tasks + tray + '</aside>' +
        '<div class="p-04-mini"><span><i></i><b>Рабочий стол 1</b> · RustOS 0.4</span><span>' + parts.openCount + ' окна · ' + dateShort(now) + '</span></div>';
    }
    if (baseId === '05') return '<div class="panel p-05" role="toolbar" aria-label="Панель задач">' + brand + start + search + tasks + tray + '</div>';
    if (baseId === '06') {
      return '<div class="panel p-06" role="toolbar" aria-label="Панель задач">' +
        '<div class="cluster-l">' + brand + start + '</div>' + tasks + '<div class="cluster-r">' + search + tray + '</div></div>';
    }
    if (baseId === '07') return '<div class="panel p-07" role="toolbar" aria-label="Панель задач">' + brand + start + search + tasks + tray + '</div>';
    if (baseId === '08') return '<div class="panel p-08" role="toolbar" aria-label="Панель задач">' + brand + start + search + tasks + tray + '</div>';
    if (baseId === '09') {
      return '<div class="panel p-09" role="toolbar" aria-label="Контекстная панель задач">' +
        '<div class="edge-strip">Край активен · Свернуть всё · Показать рабочий стол</div>' +
        contextSlotHtml(p) + search + tasks + tray + start + '</div>';
    }
    return '<div class="p-10-trigger" aria-hidden="true"><i></i><i></i><i></i></div>' +
      '<div class="panel p-10" role="toolbar" aria-label="Скрытый док">' + brand + start + tasks + search + tray + '</div>';
  }

  function buildScreenHtml(p, sources, opts) {
    const now = new Date();
    const base = isValidId(sources.base) ? sources.base : '01';
    const startId = isValidId(sources.start) ? sources.start : base;
    const tasksId = isValidId(sources.tasks) ? sources.tasks : base;
    const trayId = isValidId(sources.tray) ? sources.tray : base;
    const openCount = p.order.filter(function (id) { return p.windows[id] && p.windows[id].open; }).length;
    const parts = {
      brand: renderBrand(base),
      start: renderStartButton(base, p.startOpen),
      search: renderSearch(trayId),
      tasks: renderTasks(tasksId, p),
      tray: renderTray(trayId, p, now),
      openCount: openCount
    };
    const classes = ['rustdesk', 'tb-' + base, 'tasks-' + tasksId, 'tray-' + trayId, 'start-' + startId];
    if (p.edgeHot || p.forceEdge) classes.push('is-edge');
    if (p.startOpen) classes.push('is-start-open');
    if (p.overlay === 'tray') classes.push('is-tray-open');
    if (p.overlay === 'clock') classes.push('is-clock-open');
    if (opts && opts.inert) classes.push('is-inert');
    let html = '<div class="' + classes.join(' ') + '" data-tb-base="' + base + '"' +
      (opts && opts.inert ? ' aria-hidden="true"' : ' tabindex="0" role="application" aria-label="Рабочий стол RustOS ' + designById(base).name + '. Интерактивное превью."') + '>' +
      '<div class="desktop-bg"></div><div class="desktop-shade"></div>' +
      '<div class="desktop-icons" aria-label="Ярлыки рабочего стола">' +
      ['terminal', 'files', 'browser'].map(function (id) {
        const a = APPS[id];
        return '<button type="button" class="desk-ico" data-open-app="' + id + '" data-app-label="' + esc(appLabel(id)) + '" title="Открыть ' + a.name + '"><span class="desk-art">' + icon(a.icon) + '</span><span>' + a.name + '</span></button>';
      }).join('') + '</div>' +
      '<div class="windows-layer">' + p.order.map(function (id) { return renderWindow(id, p, base); }).join('') + '</div>' +
      '<div class="panel-layer">' + renderShell(base, parts, p, now, trayId) + '</div>' +
      renderPopover(p, trayId, now) +
      (p.startOpen ? '<div class="start-layer"><div class="start-scrim" data-action="close-start"></div>' + renderStart(startId, p, now) + '</div>' : '') +
      '</div>';
    if (opts && opts.inert) html = html.replace('class="rustdesk ', 'inert aria-hidden="true" class="rustdesk ');
    return html;
  }

  function previewSources() {
    if (ui.previewMode === 'mix' && mixIsValid(state.feedback.mix.sources)) return clone(state.feedback.mix.sources);
    const id = state.feedback.activeDesign;
    return { base: id, start: id, tasks: id, tray: id };
  }

  function filterStartMenu(root, query) {
    const menu = root.querySelector('.start-menu');
    if (!menu) return;
    const q = (query || '').trim().toLowerCase();
    let shown = 0;
    menu.querySelectorAll('[data-open-app]').forEach(function (el) {
      const match = !q || (el.getAttribute('data-app-label') || '').indexOf(q) >= 0;
      el.hidden = !match;
      if (match) shown++;
    });
    menu.querySelectorAll('.menu-section').forEach(function (sec) {
      const items = sec.querySelectorAll('[data-open-app]');
      if (!items.length) return;
      let any = false;
      items.forEach(function (el) { if (!el.hidden) any = true; });
      sec.hidden = !any;
    });
    menu.querySelectorAll('.sm-empty').forEach(function (el) { el.hidden = shown > 0; });
  }

  function updateEdgeUi() {
    const root = previewScreen.querySelector('.rustdesk');
    if (root) {
      root.classList.toggle('is-edge', !!(previewUI.edgeHot || previewUI.forceEdge));
      root.classList.toggle('is-start-open', previewUI.startOpen);
      root.classList.toggle('is-tray-open', previewUI.overlay === 'tray');
      root.classList.toggle('is-clock-open', previewUI.overlay === 'clock');
    }
    const edgeLabel = previewUI.forceEdge ? 'Край: закреплён' : (previewUI.edgeHot ? 'Край: активен' : 'Край: покой');
    const btn = document.getElementById('edgeDemoBtn');
    const textEl = document.getElementById('edgeBtnText');
    const fullEl = document.getElementById('fullbarEdge');
    if (btn) btn.setAttribute('aria-pressed', previewUI.forceEdge ? 'true' : 'false');
    if (textEl) textEl.textContent = edgeLabel;
    if (fullEl) fullEl.textContent = edgeLabel;
  }

  function renderPreview(focusTarget) {
    previewScreen.innerHTML = buildScreenHtml(previewUI, previewSources(), { inert: false });
    updateEdgeUi();
    if (focusTarget === 'start') {
      const input = previewScreen.querySelector('.start-search-input');
      if (input) { input.focus({ preventScroll: true }); const len = input.value.length; try { input.setSelectionRange(len, len); } catch (e) {} }
    } else if (focusTarget === 'term') {
      const ti = previewScreen.querySelector('[data-term-input]');
      if (ti) ti.focus({ preventScroll: true });
    } else if (typeof focusTarget === 'string' && focusTarget) {
      const sel = previewScreen.querySelector(focusTarget);
      if (sel) sel.focus({ preventScroll: true });
    } else if (!focusTarget) {
      const root = previewScreen.querySelector('.rustdesk');
      if (root) root.focus({ preventScroll: true });
    }
  }

  function topVisibleWindow() {
    let best = null;
    previewUI.order.forEach(function (id) {
      const w = previewUI.windows[id];
      if (w && w.open && !w.min && (!best || w.z > previewUI.windows[best].z)) best = id;
    });
    return best;
  }
  function openApp(id) {
    if (!APPS[id]) return;
    let w = previewUI.windows[id];
    if (!w || !w.open) {
      const d = WINDOW_DEFAULTS[id];
      w = { open: true, min: false, max: false, z: ++previewUI.z, left: d.left, top: d.top, width: d.width, height: d.height };
      previewUI.windows[id] = w;
      if (previewUI.order.indexOf(id) < 0) previewUI.order.push(id);
    } else {
      w.min = false;
      w.z = ++previewUI.z;
    }
    previewUI.active = id;
    previewUI.startOpen = false;
    previewUI.overlay = null;
    previewUI.startQuery = '';
    renderPreview();
  }
  function closeWindow(id) {
    const w = previewUI.windows[id];
    if (!w) return;
    w.open = false; w.min = false; w.max = false;
    previewUI.order = previewUI.order.filter(function (x) { return x !== id; });
    if (previewUI.active === id) previewUI.active = topVisibleWindow();
    renderPreview();
  }
  function minimizeWindow(id) {
    const w = previewUI.windows[id];
    if (!w) return;
    w.min = true;
    if (previewUI.active === id) previewUI.active = topVisibleWindow();
    renderPreview();
  }
  function maximizeWindow(id) {
    const w = previewUI.windows[id];
    if (!w) return;
    w.max = !w.max; w.min = false; w.z = ++previewUI.z; previewUI.active = id;
    renderPreview();
  }
  function taskClick(id) {
    const w = previewUI.windows[id];
    if (!w || !w.open) { openApp(id); return; }
    if (w.min) { w.min = false; w.z = ++previewUI.z; previewUI.active = id; }
    else if (previewUI.active === id) { w.min = true; previewUI.active = topVisibleWindow(); }
    else { w.z = ++previewUI.z; previewUI.active = id; }
    previewUI.startOpen = false; previewUI.overlay = null;
    renderPreview();
  }
  function runTerminalCommand(raw) {
    const cmd = (raw || '').trim();
    const p = previewUI;
    if (!cmd) { p.termLines.push({ kind: 'cmd', text: 'rustos ~ %' }); return; }
    p.termLines.push({ kind: 'cmd', text: 'rustos ~ % ' + cmd });
    if (cmd === 'clear') { p.termLines = [{ kind: 'dim', text: 'Экран очищен. Введите help для списка команд.' }]; return; }
    if (cmd === 'help') {
      p.termLines.push({ kind: 'out', text: 'help   about   date   ls   clear   echo <текст>' });
    } else if (cmd === 'about' || cmd === 'ver') {
      p.termLines.push({ kind: 'ok', text: 'RustOS 0.4.0 · rustos-gui · x86_64 · прилив 0.4' });
    } else if (cmd === 'date') {
      p.termLines.push({ kind: 'out', text: new Date().toLocaleString('ru-RU') });
    } else if (cmd === 'ls') {
      p.termLines.push({ kind: 'out', text: 'Desktop  Documents  Downloads  notes.txt  tide.png' });
    } else if (cmd.indexOf('echo ') === 0) {
      p.termLines.push({ kind: 'out', text: cmd.slice(5) });
    } else {
      p.termLines.push({ kind: 'dim', text: 'sh: ' + cmd + ': команда не найдена (демо). Введите help.' });
    }
    if (p.termLines.length > 40) p.termLines = p.termLines.slice(-40);
  }

  function focusWindowDirect(root, id) {
    const w = previewUI.windows[id];
    if (!w || !w.open) return;
    if (w.min) { w.min = false; w.z = ++previewUI.z; previewUI.active = id; renderPreview(); return; }
    if (previewUI.active !== id) {
      w.z = ++previewUI.z;
      previewUI.active = id;
      root.querySelectorAll('.rwin').forEach(function (el) {
        const on = el.getAttribute('data-window') === id && !previewUI.windows[el.getAttribute('data-window')].min;
        el.classList.toggle('is-active', on);
        el.classList.toggle('is-inactive', !on);
        if (on) el.style.zIndex = w.z;
      });
      root.querySelectorAll('.task-item').forEach(function (el) {
        const btn = el.querySelector('.task-btn');
        if (!btn) return;
        const on = btn.getAttribute('data-app') === id;
        el.classList.toggle('is-active', on);
        btn.setAttribute('aria-pressed', on ? 'true' : 'false');
        const sub = el.querySelector('.task-sub');
        if (sub) sub.textContent = on ? 'Активно' : 'Открыто';
      });
      const ctx = root.querySelector('.context-slot');
      if (ctx) {
        const a = APPS[id];
        const use = ctx.querySelector('.context-ico use');
        if (use) use.setAttribute('href', '#ic-' + a.icon);
        const b = ctx.querySelector('.context-copy b');
        if (b) b.textContent = a.name;
      }
    }
  }

  let dragState = null;

  function updateVolumeDom() {
    const root = previewScreen.querySelector('.rustdesk');
    if (!root) return;
    const val = previewUI.system.volume;
    root.querySelectorAll('[data-volume-out]').forEach(function (o) { o.textContent = val + '%'; });
    const row = root.querySelector('.volume-row');
    if (row) {
      const use = row.querySelector('.ico use');
      if (use) use.setAttribute('href', val === 0 ? '#ic-volume-off' : '#ic-volume');
    }
    const btn = root.querySelector('.tray-btn[data-tray-focus="volume"]');
    if (btn) {
      btn.classList.toggle('is-off', val === 0);
      const use = btn.querySelector('use');
      if (use) use.setAttribute('href', val === 0 ? '#ic-volume-off' : '#ic-volume');
      btn.title = 'Громкость ' + val + '%';
      btn.setAttribute('aria-label', 'Громкость ' + val + '%');
    }
  }

  function initPreviewEvents() {
    previewScreen.addEventListener('pointerdown', function (e) {
      const root = previewScreen.querySelector('.rustdesk');
      if (!root) return;
      const handle = e.target.closest('[data-drag-handle]');
      if (handle && e.button === 0 && !e.target.closest('button')) {
        const id = handle.getAttribute('data-drag-handle');
        const w = previewUI.windows[id];
        const el = root.querySelector('.rwin[data-window="' + id + '"]');
        if (!w || !el || w.max) return;
        focusWindowDirect(root, id);
        const rect = previewScreen.getBoundingClientRect();
        dragState = { id: id, el: el, handle: handle, pointerId: e.pointerId, startX: e.clientX, startY: e.clientY, left: w.left, top: w.top, rect: rect };
        el.classList.add('is-dragging');
        try { handle.setPointerCapture(e.pointerId); } catch (err) {}
        e.preventDefault();
        return;
      }
      const win = e.target.closest('.rwin');
      if (win && !e.target.closest('button, input, textarea, select, label')) {
        focusWindowDirect(root, win.getAttribute('data-window'));
      }
    });

    previewScreen.addEventListener('pointermove', function (e) {
      const root = previewScreen.querySelector('.rustdesk');
      if (!root) return;
      const rect = previewScreen.getBoundingClientRect();
      if (dragState && dragState.pointerId === e.pointerId) {
        const w = previewUI.windows[dragState.id];
        const dx = (e.clientX - dragState.startX) / rect.width * 100;
        const dy = (e.clientY - dragState.startY) / rect.height * 100;
        const left = Math.max(0, Math.min(100 - w.width, dragState.left + dx));
        const top = Math.max(0, Math.min(86 - w.height * 0.25, dragState.top + dy));
        w.left = Math.round(left * 100) / 100;
        w.top = Math.round(top * 100) / 100;
        dragState.el.style.left = w.left + '%';
        dragState.el.style.top = w.top + '%';
      } else if (e.pointerType !== 'touch') {
        const x = e.clientX - rect.left, y = e.clientY - rect.top;
        const base = root.getAttribute('data-tb-base');
        const nearBottom = y >= rect.height * 0.82;
        const nearLeft = base === '04' && x <= rect.width * 0.06;
        const hot = nearBottom || nearLeft;
        if (hot !== previewUI.edgeHot) {
          previewUI.edgeHot = hot;
          updateEdgeUi();
        }
      }
    });

    function endDrag(e) {
      if (!dragState) return;
      if (e && e.pointerId !== undefined && dragState.pointerId !== e.pointerId) return;
      dragState.el.classList.remove('is-dragging');
      try { dragState.handle.releasePointerCapture(dragState.pointerId); } catch (err) {}
      dragState = null;
    }
    previewScreen.addEventListener('pointerup', endDrag);
    previewScreen.addEventListener('pointercancel', endDrag);
    previewScreen.addEventListener('pointerleave', function () {
      if (dragState) return;
      if (previewUI.edgeHot) { previewUI.edgeHot = false; updateEdgeUi(); }
    });

    previewScreen.addEventListener('click', function (e) {
      const root = previewScreen.querySelector('.rustdesk');
      if (!root) return;

      const winAct = e.target.closest('[data-win-action]');
      if (winAct) {
        const id = winAct.getAttribute('data-app');
        const action = winAct.getAttribute('data-win-action');
        if (action === 'close') closeWindow(id);
        else if (action === 'min') minimizeWindow(id);
        else if (action === 'max') maximizeWindow(id);
        return;
      }

      const openBtn = e.target.closest('[data-open-app]');
      if (openBtn) { e.preventDefault(); openApp(openBtn.getAttribute('data-open-app')); return; }

      const sysBtn = e.target.closest('[data-sys-toggle]');
      if (sysBtn) {
        const prop = sysBtn.getAttribute('data-sys-toggle');
        previewUI.system[prop] = !previewUI.system[prop];
        renderPreview('[data-sys-toggle="' + prop + '"]');
        return;
      }

      const fileRow = e.target.closest('[data-file-row]');
      if (fileRow) {
        const list = fileRow.closest('.file-list');
        if (list) {
          list.querySelectorAll('.file-row.is-selected').forEach(function (r) { r.classList.remove('is-selected'); });
          fileRow.classList.add('is-selected');
        }
        return;
      }

      const actEl = e.target.closest('[data-action]');
      if (!actEl) return;
      const action = actEl.getAttribute('data-action');
      if (action === 'toggle-start') {
        previewUI.startOpen = !previewUI.startOpen;
        previewUI.startQuery = '';
        previewUI.overlay = null;
        renderPreview(previewUI.startOpen ? 'start' : '');
      } else if (action === 'open-search') {
        previewUI.startOpen = true; previewUI.startQuery = ''; previewUI.overlay = null;
        renderPreview('start');
      } else if (action === 'close-start') {
        previewUI.startOpen = false; previewUI.startQuery = ''; renderPreview();
      } else if (action === 'close-overlay') {
        previewUI.overlay = null; renderPreview();
      } else if (action === 'toggle-tray') {
        previewUI.overlay = previewUI.overlay === 'tray' ? null : 'tray';
        previewUI.startOpen = false; previewUI.startQuery = '';
        renderPreview();
      } else if (action === 'toggle-clock') {
        previewUI.overlay = previewUI.overlay === 'clock' ? null : 'clock';
        previewUI.startOpen = false; previewUI.startQuery = '';
        renderPreview();
      } else if (action === 'toggle-wifi') {
        previewUI.system.wifi = !previewUI.system.wifi;
        renderPreview('[data-action="toggle-wifi"]');
      } else if (action === 'toggle-dnd') {
        previewUI.system.dnd = !previewUI.system.dnd;
        renderPreview('[data-action="toggle-dnd"]');
      } else if (action === 'task') {
        taskClick(actEl.getAttribute('data-app'));
      } else if (action === 'task-close') {
        e.stopPropagation();
        closeWindow(actEl.getAttribute('data-app'));
      }
    });

    previewScreen.addEventListener('dblclick', function (e) {
      const handle = e.target.closest('[data-drag-handle]');
      if (handle && !e.target.closest('button')) maximizeWindow(handle.getAttribute('data-drag-handle'));
    });

    previewScreen.addEventListener('submit', function (e) {
      const form = e.target.closest('[data-term-form]');
      if (!form) return;
      e.preventDefault();
      const input = form.querySelector('[data-term-input]');
      runTerminalCommand(input ? input.value : '');
      renderPreview('term');
    });

    previewScreen.addEventListener('input', function (e) {
      const t = e.target;
      if (t.classList && t.classList.contains('start-search-input')) {
        previewUI.startQuery = t.value;
        filterStartMenu(previewScreen, t.value);
      } else if (t.matches && t.matches('[data-volume]')) {
        const raw = Number(t.value);
        previewUI.system.volume = Math.max(0, Math.min(100, Number.isFinite(raw) ? raw : 0));
        updateVolumeDom();
      } else if (t.matches && t.matches('[data-editor-area]')) {
        previewUI.editorText = t.value;
        const win = t.closest('.rwin');
        const meta = win ? win.querySelector('.editor-bar span:last-child') : null;
        if (meta) meta.textContent = 'Строк: ' + t.value.split('\n').length;
      }
    });

    previewScreen.addEventListener('keydown', function (e) {
      const root = previewScreen.querySelector('.rustdesk');
      if (!root) return;
      const target = e.target;
      if (target.classList && target.classList.contains('start-search-input')) {
        if (e.key === 'Enter') {
          e.preventDefault();
          const first = previewScreen.querySelector('.start-menu [data-open-app]:not([hidden])');
          if (first) openApp(first.getAttribute('data-open-app'));
        } else if (e.key === 'Escape') {
          e.preventDefault(); e.stopPropagation();
          previewUI.startOpen = false; previewUI.startQuery = ''; renderPreview();
          const r = previewScreen.querySelector('.rustdesk'); if (r) r.focus({ preventScroll: true });
        }
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.key === 'Escape') {
        e.preventDefault();
        previewUI.startOpen = !previewUI.startOpen; previewUI.startQuery = ''; previewUI.overlay = null;
        renderPreview(previewUI.startOpen ? 'start' : '');
        return;
      }
      if ((e.ctrlKey || e.metaKey) && (e.key === 'k' || e.key === 'K' || e.key === 'л' || e.key === 'Л')) {
        e.preventDefault();
        previewUI.startOpen = true; previewUI.startQuery = ''; previewUI.overlay = null;
        renderPreview('start');
        return;
      }
      if (e.key === 'Escape') {
        if (previewUI.startOpen) { previewUI.startOpen = false; previewUI.startQuery = ''; renderPreview(); root.focus({ preventScroll: true }); }
        else if (previewUI.overlay) { previewUI.overlay = null; renderPreview(); root.focus({ preventScroll: true }); }
        return;
      }
      if (target === root && e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
        e.preventDefault();
        previewUI.startOpen = true; previewUI.startQuery = e.key; previewUI.overlay = null;
        renderPreview('start');
      }
    });
  }

  const dom = {};
  let state = {
    feedback: defaultFeedback(),
    meta: { baseEtag: 'none', baseRevision: 0, pendingSync: false },
    localSavedAt: null,
    localRestored: false,
    localCorrupt: false
  };
  let ui = { filter: 'all', sideTab: 'design', previewMode: 'design', confirmAction: null, importCandidate: null };
  let previewUI = createPreviewUI();
  let previewScreen = null;
  let server = { transport: false, state: 'checking', etag: 'none', revision: 0, exists: false, feedback: null, remote: null, lastError: '' };
  let syncTimer = null;
  let busy = false;
  let editSeq = 0;

  function hasMeaningful(fb) {
    if (!fb) return false;
    if (DESIGNS.some(function (d) { return (fb.comments[d.id] || '').trim().length > 0; })) return true;
    if (fb.favorites.length || fb.compare.length) return true;
    if (fb.selection.designId || fb.selection.comment.trim() || fb.selection.confirmed) return true;
    if (MIX_KEYS.some(function (k) { return !!fb.mix.sources[k]; }) || fb.mix.comment.trim() || fb.mix.confirmed) return true;
    return false;
  }
  function setLocalStatus(kind, text) {
    const wrap = document.getElementById('localStatus');
    const txt = document.getElementById('localStatusText');
    if (!wrap || !txt) return;
    const dot = wrap.querySelector('.status-dot');
    if (dot) dot.className = 'status-dot ' + (kind === 'saved' ? 'is-ok' : (kind === 'saving' ? 'is-save' : (kind === 'error' ? 'is-err' : 'is-warn')));
    txt.textContent = text;
  }
  function setServerState(next) { server.state = next; updateTopStatus(); }
  function updateTopStatus() {
    const pill = document.getElementById('serverPill');
    const dot = document.getElementById('serverDot');
    const txt = document.getElementById('serverPillText');
    if (!pill || !dot || !txt) return;
    const map = {
      checking: ['Проверка сервера…', 'is-save'],
      synced: [server.exists ? 'Сохранено на сервере' : 'Сервер готов', 'is-ok'],
      pending: ['Правки · автосохранение', 'is-save'],
      saving: ['Сохранение на сервере…', 'is-save'],
      conflict: ['Конфликт версий', 'is-err'],
      corrupt: ['feedback.json повреждён', 'is-err'],
      error: ['Сервер недоступен', 'is-err'],
      offline: [server.transport ? 'Сервер недоступен' : 'Офлайн-режим · HTML', 'is-warn']
    };
    const item = map[server.state] || map.offline;
    pill.setAttribute('data-state', server.state);
    dot.className = 'status-dot ' + item[1];
    txt.textContent = item[0];
    pill.title = server.transport
      ? 'Локальный сервер · ревизия ' + (server.revision || 0) + ' · ' + FEEDBACK_FILE
      : 'Открыто как локальный файл. Правки сохраняются в localStorage; для записи feedback.json запустите локальный сервер.';
  }
  function isHttpLoopback() {
    const proto = location.protocol;
    const host = location.hostname;
    return (proto === 'http:' || proto === 'https:') && (host === '127.0.0.1' || host === 'localhost' || host === '[::1]');
  }
  function showToast(message, tone, ms) {
    const host = document.getElementById('toastHost');
    if (!host) return;
    const node = document.createElement('div');
    node.className = 'toast' + (tone === 'warn' ? ' is-warn' : (tone === 'err' ? ' is-err' : ''));
    node.textContent = message;
    host.appendChild(node);
    setTimeout(function () {
      node.classList.add('is-leaving');
      setTimeout(function () { if (node.parentNode) node.parentNode.removeChild(node); }, 230);
    }, ms || 3300);
  }

  function markDirty() {
    editSeq++;
    state.feedback.updatedAt = nowIso();
    writeLocal(true);
    if (server.transport && ['synced', 'pending', 'error', 'offline'].indexOf(server.state) >= 0) {
      setServerState('pending');
      scheduleAutoSync();
    } else {
      updateTopStatus();
    }
    updateSyncCardDom();
  }
  function scheduleAutoSync() {
    if (!server.transport) return;
    clearTimeout(syncTimer);
    syncTimer = setTimeout(function () {
      if (server.state === 'pending' && !busy) syncToServer(false);
    }, 1100);
  }
  function updateSyncCardDom() {
    const card = document.getElementById('syncCard');
    if (!card) return;
    const dirty = state.meta.pendingSync || ['pending', 'saving', 'conflict', 'error'].indexOf(server.state) >= 0;
    card.classList.toggle('is-dirty', dirty);
    const status = document.getElementById('syncCardStatus');
    if (status) status.textContent = (server.state === 'saving' ? 'идёт запись' : (server.state === 'conflict' ? 'нужен выбор' : (server.state === 'error' ? 'ошибка' : (state.meta.pendingSync ? 'есть локальные правки' : 'синхронизировано'))));
    const saved = document.getElementById('syncSavedAt');
    if (saved) saved.textContent = state.feedback.savedAt ? new Date(state.feedback.savedAt).toLocaleString('ru-RU') : 'ещё не записывался';
    const rev = document.getElementById('syncRevision');
    if (rev) rev.textContent = String(server.revision || state.feedback.revision || 0);
  }
  async function readJson(res) {
    try { return await res.json(); } catch (e) { return { ok: false, error: 'bad_json', message: 'Некорректный ответ сервера' }; }
  }

  async function initServer() {
    server.transport = isHttpLoopback();
    if (!server.transport) { server.state = 'offline'; updateTopStatus(); return; }
    setServerState('checking');
    try {
      const res = await fetch('/api/feedback', { cache: 'no-store', credentials: 'same-origin' });
      const data = await readJson(res);
      if (res.ok) {
        await reconcileWithServer(data);
      } else if (data.error === 'corrupt') {
        server.state = 'corrupt'; server.etag = data.etag || 'none'; server.revision = data.revision || 0; server.exists = true; server.feedback = null;
        updateTopStatus();
        showToast('feedback.json повреждён. Локальные правки сохранены в браузере; откройте вкладку «Итог» для решения.', 'err', 6000);
      } else {
        throw new Error(data.message || data.error || ('HTTP ' + res.status));
      }
    } catch (e) {
      server.state = 'error'; server.lastError = e.message || String(e);
      updateTopStatus();
      if (state.localRestored) showToast('Локальный сервер недоступен. Восстановлены правки из localStorage.', 'warn', 4600);
    }
  }

  async function reconcileWithServer(data) {
    server.etag = data.etag || 'none';
    server.revision = data.revision || 0;
    server.exists = !!data.exists;
    server.feedback = data.feedback || null;
    server.remote = data.feedback || null;
    if (state.meta.pendingSync) {
      if ((!data.exists && state.meta.baseEtag === 'none') || state.meta.baseEtag === server.etag) {
        setServerState('pending');
        scheduleAutoSync();
      } else {
        server.state = 'conflict';
        ui.sideTab = 'final';
        updateTopStatus();
        renderSidePane();
        showToast('На сервере уже есть другая версия. Ваши локальные правки сохранены — выберите версию во вкладке «Итог».', 'warn', 6000);
      }
      return;
    }
    if (data.exists && data.feedback) {
      const checked = validateFeedback(data.feedback);
      if (!checked.ok) { server.state = 'corrupt'; updateTopStatus(); return; }
      state.feedback = checked.value;
      state.meta = { baseEtag: server.etag, baseRevision: server.revision, pendingSync: false };
      writeLocal(false);
      server.state = 'synced';
      resetPreviewUiForActive();
      renderAll();
      return;
    }
    if (hasMeaningful(state.feedback)) {
      state.meta.baseEtag = server.etag;
      state.meta.baseRevision = server.revision;
      state.meta.pendingSync = true;
      writeLocal(true);
      setServerState('pending');
      scheduleAutoSync();
      return;
    }
    state.meta.baseEtag = server.etag;
    state.meta.baseRevision = server.revision;
    server.state = 'synced';
    updateTopStatus();
  }

  async function syncToServer(force) {
    if (!server.transport) {
      writeLocal(true); updateTopStatus();
      showToast('Локальный сервер не подключён. Правки сохранены в браузере — используйте экспорт JSON.', 'warn', 4300);
      return false;
    }
    if (busy) return false;
    busy = true;
    clearTimeout(syncTimer);
    setServerState('saving');
    updateSyncCardDom();
    const payload = clone(state.feedback);
    const sentSeq = editSeq;
    payload.updatedAt = payload.updatedAt || nowIso();
    const baseEtag = force ? (server.etag || 'none') : (state.meta.baseEtag || 'none');
    try {
      const res = await fetch('/api/feedback', {
        method: 'PUT', cache: 'no-store', credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json', 'X-RustOS-Request': 'taskbar-feedback' },
        body: JSON.stringify({ baseEtag: baseEtag, force: !!force, feedback: payload })
      });
      const data = await readJson(res);
      if (res.status === 409) {
        const cur = data.current || {};
        server.etag = cur.etag || server.etag;
        server.revision = cur.revision || server.revision;
        server.exists = !!cur.exists;
        server.feedback = cur.feedback || null;
        server.remote = cur.feedback || null;
        server.state = 'conflict';
        ui.sideTab = 'final';
        updateTopStatus();
        renderSidePane();
        showToast('Файл feedback.json изменился на сервере. Ваши правки сохранены локально — выберите версию во вкладке «Итог».', 'warn', 6000);
        return false;
      }
      if (res.status === 422 && data.error === 'corrupt') {
        server.etag = data.etag || server.etag;
        server.state = 'corrupt';
        updateTopStatus();
        renderSidePane();
        showToast('feedback.json повреждён. Сервер не перезаписал его без вашего решения.', 'err', 5600);
        return false;
      }
      if (!res.ok) throw new Error(data.message || data.error || ('HTTP ' + res.status));
      const checked = validateFeedback(data.feedback);
      if (!checked.ok) throw new Error('Сервер вернул JSON, не прошедший проверку');
      state.feedback = checked.value;
      server.etag = data.etag; server.revision = data.revision; server.exists = true;
      server.feedback = clone(checked.value); server.remote = clone(checked.value);
      if (editSeq !== sentSeq) {
        // Пока шёл PUT, пользователь продолжил редактировать. Сохраняем более новые правки локально.
        state.meta = { baseEtag: data.etag, baseRevision: data.revision, pendingSync: true };
        state.feedback.revision = data.revision;
        state.feedback.savedAt = checked.value.savedAt;
        server.state = 'pending';
        writeLocal(true);
        updateTopStatus();
        updateSyncCardDom();
        scheduleAutoSync();
        return false;
      }
      state.meta = { baseEtag: data.etag, baseRevision: data.revision, pendingSync: false };
      server.state = 'synced';
      writeLocal(false);
      setLocalStatus('saved', 'Сохранено в браузере и на сервере');
      updateTopStatus();
      updateSyncCardDom();
      return true;
    } catch (e) {
      server.state = 'error'; server.lastError = e.message || String(e);
      updateTopStatus();
      updateSyncCardDom();
      showToast('Не удалось записать на сервер: ' + server.lastError + '. Черновик сохранён в браузере.', 'err', 5600);
      return false;
    } finally {
      busy = false;
    }
  }

  async function saveNow() {
    clearTimeout(syncTimer);
    const ok = writeLocal(!!state.meta.pendingSync);
    if (!ok) { showToast('Браузер запретил localStorage. Экспортируйте JSON вручную.', 'err', 5000); return; }
    if (!server.transport) {
      showToast('Сохранено в localStorage. Для записи в feedback.json откройте страницу через локальный сервер.', 'warn', 4300);
      return;
    }
    if (server.state === 'conflict' || server.state === 'corrupt') {
      ui.sideTab = 'final'; renderSidePane();
      showToast('Сначала выберите версию или разрешите перезапись с резервной копией во вкладке «Итог».', 'warn', 4600);
      return;
    }
    state.feedback.updatedAt = nowIso();
    const okSync = await syncToServer(false);
    if (okSync) showToast('Сохранено в ' + FEEDBACK_FILE + ' (ревизия ' + server.revision + ').', 'ok');
  }

  async function checkServerForUpdates() {
    if (!server.transport || busy || ['checking', 'saving', 'conflict', 'corrupt'].indexOf(server.state) >= 0) return;
    const ae = document.activeElement;
    if (ae && ['TEXTAREA', 'INPUT', 'SELECT'].indexOf(ae.tagName) >= 0) return;
    if (document.querySelector('dialog[open]')) return;
    try {
      const seenSeq = editSeq;
      const res = await fetch('/api/feedback', { cache: 'no-store', credentials: 'same-origin' });
      const data = await readJson(res);
      if (!res.ok) return;
      if ((data.etag || 'none') === (state.meta.baseEtag || 'none')) return;
      if (editSeq !== seenSeq) {
        if (editSeq !== 0 && state.meta.pendingSync) setServerState('conflict');
        return;
      }
      if (state.meta.pendingSync) {
        server.etag = data.etag || 'none'; server.revision = data.revision || 0; server.exists = !!data.exists; server.remote = data.feedback || null;
        setServerState('conflict'); updateSyncCardDom(); return;
      }
      if (data.exists && data.feedback) {
        const checked = validateFeedback(data.feedback);
        if (!checked.ok) return;
        state.feedback = checked.value;
        state.meta = { baseEtag: data.etag, baseRevision: data.revision || 0, pendingSync: false };
        server.etag = data.etag; server.revision = data.revision || 0; server.exists = true;
        server.feedback = clone(checked.value); server.remote = clone(checked.value);
        writeLocal(false);
        setServerState('synced');
        resetPreviewUiForActive();
        renderAll();
        showToast('Получены изменения с сервера.', 'ok');
      } else if (!data.exists && state.meta.baseEtag !== 'none') {
        server.etag = 'none'; server.revision = 0; server.exists = false; server.remote = null;
        state.meta.baseEtag = 'none'; state.meta.baseRevision = 0; state.meta.pendingSync = true;
        writeLocal(true); setServerState('pending'); updateSyncCardDom();
      }
    } catch (e) {}
  }

  const MIX_LABELS = {
    base: { title: 'Основа панели', sub: 'поверхность, геометрия, окна', glyph: '▱' },
    start: { title: '«Пуск» и меню', sub: 'разметка, поиск, плитки', glyph: '⊞' },
    tasks: { title: 'Группа задач', sub: 'кнопки окон, подписи, состояние', glyph: '▥' },
    tray: { title: 'Трей, часы и поиск', sub: 'индикаторы, часы, поле поиска', glyph: '◉' }
  };

  function fmtDateTime(iso) {
    if (!iso) return '—';
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return '—';
    try { return d.toLocaleString('ru-RU', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' }); }
    catch (e) { return d.toISOString(); }
  }
  function resetPreviewUiForActive() {
    previewUI = createPreviewUI();
    dragState = null;
  }
  function markedPool() {
    const out = [];
    state.feedback.favorites.concat(state.feedback.compare).forEach(function (id) { if (out.indexOf(id) < 0) out.push(id); });
    return out;
  }
  function confirmedCount() { return (state.feedback.selection.confirmed ? 1 : 0) + (state.feedback.mix.confirmed && mixIsValid(state.feedback.mix.sources) ? 1 : 0); }

  function renderGallery() {
    const filter = ui.filter;
    const fb = state.feedback;
    const list = DESIGNS.filter(function (d) {
      if (filter === 'favorites') return fb.favorites.indexOf(d.id) >= 0;
      if (filter === 'compare') return fb.compare.indexOf(d.id) >= 0;
      return true;
    });
    const sources = fb.mix.sources;
    const usedKeys = MIX_KEYS.filter(function (k) { return sources[k] === fb.activeDesign; });
    let html = '';
    list.forEach(function (d) {
      const current = fb.activeDesign === d.id && ui.previewMode === 'design';
      const isFav = fb.favorites.indexOf(d.id) >= 0;
      const hasComment = (fb.comments[d.id] || '').trim().length > 0;
      const inMix = usedKeys.length > 0;
      const cls = 'design-card' + (current ? ' is-current' : '') + (inMix && !current ? ' is-mix-source' : '');
      html += '<div class="' + cls + '" data-card="' + d.id + '">' +
        '<button type="button" class="card-pick" data-pick="' + d.id + '" aria-label="Открыть композицию ' + d.id + ' ' + esc(d.name) + '"' + (current ? ' aria-current="true"' : '') + '>' +
        '<span class="mini-screen" data-mini="' + d.id + '" aria-hidden="true"><i class="mini-win a"></i><i class="mini-win b"></i><i class="mini-panel"></i></span>' +
        '<span class="card-copy"><span class="card-title-row"><span class="card-index">' + d.id + '</span><span class="card-title">' + esc(d.name) + '</span>' +
        (hasComment ? '<span class="card-mini-ico is-comment" title="Комментарий сохранён">' + icon('editor') + '</span>' : '') +
        (inMix ? '<span class="card-mini-ico" title="Источник для: ' + usedKeys.map(function (k) { return MIX_LABELS[k].title; }).join(', ') + '">' + icon('grid') + '</span>' : '') +
        '</span><span class="card-desc">' + esc(d.family) + ' · ' + esc(d.start) + '</span>' +
        '<span class="card-meta"><span>' + esc(d.density.split('·')[0].trim()) + '</span><i></i><span class="source-tag">' + (inMix ? 'в сборке' : esc(d.tags[0])) + '</span></span></span></button>' +
        '<button type="button" class="card-star' + (isFav ? ' is-on' : '') + '" data-star="' + d.id + '" aria-pressed="' + isFav + '" aria-label="' + (isFav ? 'Убрать из избранного' : 'Добавить в избранное') + ': ' + esc(d.name) + '" title="' + (isFav ? 'Убрать из избранного' : 'В избранное') + '">' + icon('star') + '</button></div>';
    });
    if (!html) {
      const title = filter === 'favorites' ? 'В избранном пока пусто' : 'В сравнении пока пусто';
      const hint = filter === 'favorites' ? 'Отмечайте звёздочкой варианты, к которым хотите вернуться.' : 'Нажмите «Сравнить» у карточки или в шапке превью.';
      html = '<div class="gallery-empty"><div>' + title + '<br><small>' + hint + '</small></div><br><button type="button" class="btn btn-sm btn-line" data-filter-reset="all">Показать все 10</button></div>';
    }
    dom.galleryList.innerHTML = html;
    document.getElementById('galleryTotal').textContent = String(list.length);
    document.getElementById('filterCountFav').textContent = String(fb.favorites.length);
    document.getElementById('filterCountCompare').textContent = String(fb.compare.length);
    document.querySelectorAll('.filter-chip').forEach(function (btn) {
      const on = btn.getAttribute('data-filter') === filter;
      btn.classList.toggle('is-active', on);
      btn.setAttribute('aria-selected', on ? 'true' : 'false');
    });
  }

  function renderStageInfo() {
    const fb = state.feedback;
    if (ui.previewMode === 'mix' && !mixIsValid(fb.mix.sources)) ui.previewMode = 'design';
    const mixed = ui.previewMode === 'mix';
    const d = designById(fb.activeDesign);
    let title, desc, eyebrow, tags;
    if (mixed) {
      const src = fb.mix.sources;
      const unique = mixUniqueCount(src);
      title = 'Моя сборка';
      eyebrow = 'Ваша сборка · ' + unique + ' разные композиции';
      desc = MIX_KEYS.map(function (k) { return MIX_LABELS[k].title + ' — ' + src[k] + ' «' + designById(src[k]).name + '»'; }).join(' · ') + '.';
      tags = MIX_KEYS.map(function (k) { return '<span class="tag tag-accent">' + MIX_LABELS[k].title + ': ' + src[k] + '</span>'; }).join('');
      tags += '<span class="tag ' + (fb.mix.confirmed ? 'tag-accent' : 'tag-amber') + '">' + (fb.mix.confirmed ? 'итог подтверждён' : 'черновик сборки') + '</span>';
    } else {
      title = d.name;
      eyebrow = 'Композиция ' + d.id + ' из 10';
      desc = d.desc;
      tags = d.tags.map(function (t, i) { return '<span class="tag ' + (i === 0 ? 'tag-accent' : (i === 2 ? 'tag-amber' : '')) + '">' + esc(t) + '</span>'; }).join('') +
        '<span class="tag">' + esc(d.density) + '</span>' +
        (fb.selection.confirmed && fb.selection.designId === d.id ? '<span class="tag tag-accent">ваш подтверждённый выбор</span>' : '');
    }
    document.getElementById('stageEyebrow').textContent = eyebrow;
    document.getElementById('stageTitle').textContent = title;
    document.getElementById('stageDesc').textContent = desc;
    document.getElementById('stageTags').innerHTML = tags;
    document.getElementById('fullbarTitle').textContent = mixed ? 'Моя сборка · ' + mixUniqueCount(fb.mix.sources) + ' источника' : d.id + ' · ' + d.name;
    const modeDesign = document.getElementById('modeDesignBtn');
    const modeMix = document.getElementById('modeMixBtn');
    modeDesign.classList.toggle('is-active', !mixed);
    modeDesign.setAttribute('aria-pressed', String(!mixed));
    modeMix.disabled = !mixIsValid(fb.mix.sources);
    modeMix.classList.toggle('is-active', mixed);
    modeMix.setAttribute('aria-pressed', String(mixed));
    modeMix.title = modeMix.disabled ? 'Сначала назначьте минимум 3 разные композиции во вкладке «Сборка»' : 'Показать собранную панель';
    document.getElementById('compareNowBtn').setAttribute('aria-pressed', String(fb.compare.indexOf(fb.activeDesign) >= 0));
    renderPreview();
  }

  function renderAll() {
    renderGallery();
    renderStageInfo();
    renderSidePane();
    updateTopStatus();
    updateSyncCardDom();
    updateFlowSteps();
  }
  function updateFlowSteps() {
    const steps = document.querySelectorAll('.topbar-center .flow-step');
    if (steps.length < 3) return;
    const fb = state.feedback;
    const mixStarted = MIX_KEYS.some(function (k) { return !!fb.mix.sources[k]; }) || !!fb.mix.comment.trim();
    const anyViewed = hasMeaningful(fb);
    const anyConfirmed = confirmedCount() > 0;
    steps[0].classList.toggle('is-on', true);
    steps[1].classList.toggle('is-on', ui.sideTab === 'mix' || ui.sideTab === 'final' || mixStarted || ui.previewMode === 'mix');
    steps[2].classList.toggle('is-on', anyConfirmed || ui.sideTab === 'final');
    void anyViewed;
  }

  function sideTabsChrome() {
    document.querySelectorAll('.side-tab').forEach(function (btn) {
      const on = btn.getAttribute('data-side-tab') === ui.sideTab;
      btn.classList.toggle('is-active', on);
      btn.setAttribute('aria-selected', on ? 'true' : 'false');
    });
    const fb = state.feedback;
    const commented = DESIGNS.filter(function (d) { return (fb.comments[d.id] || '').trim().length > 0; }).length;
    const dotDesign = document.getElementById('tabDotDesign');
    dotDesign.className = 'tab-dot' + (fb.selection.confirmed ? ' is-ok' : (commented > 0 ? ' is-warn' : ''));
    const dotMix = document.getElementById('tabDotMix');
    const mixStarted = MIX_KEYS.some(function (k) { return !!fb.mix.sources[k]; }) || !!fb.mix.comment.trim();
    dotMix.className = 'tab-dot' + (fb.mix.confirmed && mixIsValid(fb.mix.sources) ? ' is-ok' : (mixStarted ? ' is-warn' : ''));
    const dotFinal = document.getElementById('tabDotFinal');
    dotFinal.className = 'tab-dot' + (confirmedCount() > 0 ? ' is-ok' : (hasMeaningful(fb) ? ' is-warn' : ''));
  }

  function renderDesignSide() {
    const fb = state.feedback;
    const id = fb.activeDesign;
    const d = designById(id);
    const comment = fb.comments[id] || '';
    const isFav = fb.favorites.indexOf(id) >= 0;
    const inCompare = fb.compare.indexOf(id) >= 0;
    const sel = fb.selection;
    const chosenHere = sel.confirmed && sel.designId === id;
    let other = '';
    if (sel.designId && sel.designId !== id) {
      other = '<p class="micro">Сейчас подтверждён вариант ' + sel.designId + ' «' + esc(designById(sel.designId).name) + '». Новый выбор заменит его после подтверждения.</p>';
    }
    const html = '<div class="side-card">' +
      '<div class="card-top"><span class="badge is-teal">' + d.id + ' · ' + esc(d.family) + '</span><span class="badge">' + esc(d.density.split('·')[0].trim()) + '</span></div>' +
      '<h2>' + esc(d.name) + '</h2><p class="side-lead">' + esc(d.desc) + '</p>' +
      '<div class="tag-row">' + d.tags.map(function (t) { return '<span class="tag">' + esc(t) + '</span>'; }).join('') + '</div>' +
      '<div class="two-buttons">' +
      '<button type="button" class="btn ' + (isFav ? 'btn-ghost is-on' : 'btn-ghost') + '" data-side-action="fav" aria-pressed="' + isFav + '">' + icon('star') + (isFav ? 'В избранном' : 'В избранное') + '</button>' +
      '<button type="button" class="btn ' + (inCompare ? 'btn-line' : 'btn-ghost') + '" data-side-action="compare" aria-pressed="' + inCompare + '">' + icon('grid') + (inCompare ? 'В сравнении' : 'Сравнить') + '</button>' +
      '</div><p class="micro">' + esc(d.geometry) + '</p></div>' +
      '<div class="side-card">' +
      '<div class="card-top"><span class="eyebrow">Личный комментарий к варианту ' + id + '</span><span class="badge ' + (comment.trim() ? 'is-success' : '') + '" id="commentState">' + (comment.trim() ? 'сохранён' : 'пусто') + '</span></div>' +
      '<label class="field-label" for="commentBox">Что нравится и что изменить в композиции ' + id + '?</label>' +
      '<textarea id="commentBox" data-comment="' + id + '" maxlength="' + MAX_COMMENT + '" spellcheck="true" placeholder="Например: оставить плавающий док, но сделать подписи задач постоянными…">' + esc(comment) + '</textarea>' +
      '<div class="field-foot"><span>Хранится отдельно для каждого из 10 вариантов</span><span id="commentCount">' + comment.length + ' / ' + MAX_COMMENT + '</span></div>' +
      '<button type="button" class="btn btn-soft btn-wide" data-side-action="save-comment">' + icon('check') + 'Сохранить комментарий</button>' +
      '<p class="micro">Черновик автоматически сохраняется в этом браузере. Кнопка сразу записывает его в feedback.json через локальный сервер.</p></div>' +
      '<div class="side-card">' +
      '<div class="card-top"><span class="eyebrow">Ваше решение</span>' + (chosenHere ? '<span class="badge is-success">выбран вами</span>' : '') + '</div>' +
      '<h2>' + (chosenHere ? 'Это ваш выбор' : 'Выбрать этот вариант?') + '</h2>' +
      '<p class="side-lead">' + (chosenHere ? 'Вариант ' + id + ' подтверждён ' + fmtDateTime(sel.confirmedAt) + '. Его можно переподтвердить после правки комментария.' : 'Композиция ' + id + ' станет вашим выбором для переноса в rustos-gui только после подтверждения в диалоге.') + '</p>' +
      '<button type="button" class="btn btn-primary btn-wide" data-side-action="choose">' + icon('check') + (chosenHere ? 'Выбран и подтверждён' : 'Выбрать вариант ' + id) + '</button>' + other +
      '<p class="micro">До вашего подтверждения панель в нативной ОС не меняется. Ваши комментарии и оценки сохраняются автоматически.</p></div>' +
      '<p class="side-tip">Совет: отметьте 3–4 композиции, сравните их, затем соберите вкладку «Сборка» из лучшей основы, «Пуска», задач и трея.</p>';
    return html;
  }

  function sourceOptions(key) {
    const current = state.feedback.mix.sources[key];
    let html = '<option value=""' + (!current ? ' selected' : '') + '>Выберите источник…</option>';
    DESIGNS.forEach(function (d) {
      html += '<option value="' + d.id + '"' + (current === d.id ? ' selected' : '') + '>' + d.id + ' · ' + esc(d.name) + '</option>';
    });
    return html;
  }

  function renderMixSide() {
    const m = state.feedback.mix;
    const src = m.sources;
    const distinct = mixUniqueCount(src);
    const complete = mixIsComplete(src);
    const valid = mixIsValid(src);
    const anySource = MIX_KEYS.some(function (k) { return !!src[k]; });
    const pool = markedPool();
    const rows = MIX_KEYS.map(function (k) {
      const label = MIX_LABELS[k];
      const chosen = src[k] ? designById(src[k]) : null;
      return '<div class="source-row"><span class="source-icon" aria-hidden="true">' + label.glyph + '</span>' +
        '<span class="source-copy"><b>' + label.title + '</b><small title="' + (chosen ? esc(chosen.family + ' · ' + chosen.name) : label.sub) + '">' + (chosen ? esc(chosen.family + ' · ' + chosen.name) : label.sub) + '</small></span>' +
        '<span class="select-wrap"><select data-mix-source="' + k + '" class="' + (!src[k] ? 'is-empty' : '') + '" aria-label="Источник для: ' + label.title + '">' + sourceOptions(k) + '</select></span></div>';
    }).join('');
    let bars = '';
    for (let i = 1; i <= 3; i++) bars += '<i class="' + (distinct >= i ? 'is-on' : '') + '"></i>';
    const hint = pool.length >= 3
      ? 'В избранном и сравнении отмечено ' + pool.length + ' разн. — можно подставить их одним нажатием.'
      : 'Отметьте звёздочкой или добавьте в сравнение минимум 3 разные композиции, чтобы подставить их одним нажатием.';
    let commentMeta = 'Комментарий относится ко всей сборке';
    if (m.confirmedAt) commentMeta = 'Подтверждено ' + fmtDateTime(m.confirmedAt);
    return '<div class="side-card">' +
      '<div class="card-top"><span class="eyebrow">Конструктор из 3–4 источников</span><span class="badge ' + (valid ? 'is-success' : 'is-warn') + '">' + (valid ? 'можно собирать' : distinct + ' из 3 разных') + '</span></div>' +
      '<h2>Собрать свой общий стиль</h2>' +
      '<p class="side-lead">Назначьте источник отдельно для каждой части панели. Нужны минимум 3 разные композиции из 10; четвёртый слот может повторить один из выбранных источников.</p>' +
      '<div class="source-list">' + rows + '</div>' +
      '<div class="diversity' + (valid ? ' is-valid' : '') + '"><div class="diversity-head"><b>' + (valid ? 'Композиции разные — можно собирать' : (complete ? 'Нужна ещё одна другая композиция' : 'Заполните все четыре источника')) + '</b><span>' + distinct + ' / 3</span></div><div class="diversity-bar" aria-hidden="true">' + bars + '</div></div>' +
      '<div class="mix-tools"><button type="button" class="btn btn-ghost" data-side-action="autofill-mix"' + (pool.length >= 3 ? '' : ' disabled') + ' title="Подставить из избранного и сравнения">' + icon('star') + 'Из отмеченных</button>' +
      '<button type="button" class="btn btn-ghost" data-side-action="reset-mix"' + (anySource ? '' : ' disabled') + '>Сбросить источники</button></div>' +
      '<p class="micro">' + hint + '</p></div>' +
      '<div class="side-card">' +
      '<div class="card-top"><span class="eyebrow">Живой предпросмотр</span><span class="badge ' + (m.confirmed && valid ? 'is-success' : (valid ? 'is-teal' : '')) + '">' + (m.confirmed && valid ? 'итог подтверждён' : (valid ? '3–4 источника' : 'не готово')) + '</span></div>' +
      '<h2>Проверить сборку</h2>' +
      '<p class="side-lead">' + (valid ? 'Переключите превью на «Моя сборка»: Пуск, задачи, трей и поиск из выбранных источников будут работать как единая панель.' : 'Заполните все четыре поля минимум тремя разными композициями, чтобы включить живую сборку.') + '</p>' +
      '<button type="button" class="btn btn-primary btn-wide" data-side-action="preview-mix"' + (valid ? '' : ' disabled') + '>' + icon('grid') + (ui.previewMode === 'mix' ? 'Сборка открыта в превью' : 'Показать сборку в превью') + '</button>' +
      '<label class="field-label" for="mixComment">Комментарий к итоговой сборке</label>' +
      '<textarea id="mixComment" data-mix-comment maxlength="' + MAX_COMMENT + '" spellcheck="true" placeholder="Что сохранить в итоге, что поправить перед переносом в rustos-gui…"' + (valid ? '' : ' disabled') + '>' + esc(m.comment) + '</textarea>' +
      '<div class="field-foot"><span>' + commentMeta + '</span><span id="mixCommentCount">' + m.comment.length + ' / ' + MAX_COMMENT + '</span></div>' +
      '<button type="button" class="btn btn-ghost btn-wide" data-side-action="save-mix-comment"' + (valid ? '' : ' disabled') + '>' + icon('check') + 'Сохранить комментарий к сборке</button></div>' +
      '<div class="side-card">' +
      '<div class="card-top"><span class="eyebrow">Финальное подтверждение</span>' + (m.confirmed && valid ? '<span class="badge is-success">подтверждено</span>' : '') + '</div>' +
      '<h2>' + (m.confirmed && valid ? 'Сборка подтверждена' : 'Подтвердить итог') + '</h2>' +
      '<p class="side-lead">' + (m.confirmed && valid ? 'Итог сохранён как ваш выбор. При изменении источников подтверждение сбрасывается, чтобы в файл не попала устаревшая комбинация.' : 'Проверьте источники и комментарий. Подтверждение — только ваше действие; до него агент ничего не переносит.') + '</p>' +
      '<button type="button" class="btn ' + (m.confirmed && valid ? 'btn-line' : 'btn-primary') + ' btn-wide" data-side-action="confirm-mix"' + (valid ? '' : ' disabled') + '>' + icon('check') + (m.confirmed && valid ? 'Переподтвердить сборку' : 'Подтвердить сборку') + '</button>' +
      (m.confirmed && valid ? '<button type="button" class="btn btn-ghost btn-wide" data-side-action="unconfirm-mix">Снять подтверждение</button>' : '') + '</div>';
  }

  function renderFinalSide() {
    const fb = state.feedback;
    const sel = fb.selection;
    const selDesign = sel.designId ? designById(sel.designId) : null;
    const m = fb.mix;
    const valid = mixIsValid(m.sources);
    const commented = DESIGNS.filter(function (d) { return (fb.comments[d.id] || '').trim().length > 0; }).length;
    let selHtml = '<div class="final-choice' + (sel && sel.confirmed ? ' is-set' : '') + '">' +
      '<div class="final-choice-head"><span class="num">01</span><div><small>Отдельный вариант</small><b>' + (selDesign ? selDesign.id + ' · ' + esc(selDesign.name) : 'Пока не выбран') + '</b></div>' +
      (sel && sel.confirmed ? '<span class="choice-check" aria-label="Подтверждено">' + icon('check') + '</span>' : '') + '</div>';
    if (selDesign) {
      selHtml += '<p>' + (sel.confirmed ? 'Подтверждён ' + fmtDateTime(sel.confirmedAt) + '. ' : 'Кандидат ещё не подтверждён. ') +
        (sel.comment.trim() ? 'Комментарий: «' + esc(sel.comment) + '»' : 'Комментарий не добавлен.') + '</p>' +
        '<div class="two-buttons"><button type="button" class="btn btn-ghost" data-side-action="open-selected">Открыть в студии</button>' +
        (sel.confirmed ? '<button type="button" class="btn btn-ghost" data-side-action="reset-selection">Снять выбор</button>' : '<button type="button" class="btn btn-primary" data-side-action="choose-selected">Подтвердить</button>') + '</div>';
    } else {
      selHtml += '<p>Откройте понравившуюся композицию и нажмите «Выбрать вариант» на вкладке «Вариант». Здесь появится подтверждённый итог.</p>';
    }
    selHtml += '</div>';

    let mixHtml = '<div class="final-choice' + (m.confirmed && valid ? ' is-set' : '') + '">' +
      '<div class="final-choice-head"><span class="num">02</span><div><small>Сборка из источников</small><b>' +
      (valid ? MIX_KEYS.map(function (k) { return m.sources[k]; }).join(' / ') + ' · ' + mixUniqueCount(m.sources) + ' источника' : (mixIsComplete(m.sources) ? 'Нужны 3 разные композиции' : 'Пока не собрана')) + '</b></div>' +
      (m.confirmed && valid ? '<span class="choice-check" aria-label="Подтверждено">' + icon('check') + '</span>' : '') + '</div>';
    if (valid) {
      mixHtml += '<p>' + (m.confirmed ? 'Подтверждена ' + fmtDateTime(m.confirmedAt) + '. ' : 'Черновик ещё не подтверждён. ') +
        (m.comment.trim() ? 'Комментарий: «' + esc(m.comment) + '»' : 'Комментарий не добавлен.') + '</p>' +
        '<dl class="final-sources">' + MIX_KEYS.map(function (k) {
          return '<dt>' + MIX_LABELS[k].title + '</dt><dd>' + m.sources[k] + ' · ' + esc(designById(m.sources[k]).name) + '</dd>';
        }).join('') + '</dl>' +
        '<div class="two-buttons"><button type="button" class="btn btn-ghost" data-side-action="open-mix">Открыть сборку</button>' +
        (m.confirmed ? '<button type="button" class="btn btn-ghost" data-side-action="unconfirm-mix">Снять подтверждение</button>' : '<button type="button" class="btn btn-primary" data-side-action="confirm-mix">Подтвердить</button>') + '</div>';
    } else {
      mixHtml += '<p>Во вкладке «Сборка» назначьте основу панели, «Пуск», группу задач и трей из 3–4 разных композиций. После проверки в превью подтвердите итог.</p>' +
        '<div class="two-buttons"><button type="button" class="btn btn-ghost btn-wide" data-side-action="go-mix">Перейти к сборке</button></div>';
    }
    mixHtml += '</div>';

    let syncTone = 'badge';
    let syncBadge = 'ожидает';
    let syncTitle = 'Локальное сохранение';
    let syncDesc = '';
    let syncActions = '';
    if (!server.transport) {
      syncTone = 'badge is-warn'; syncBadge = 'офлайн-HTML';
      syncTitle = 'Автономный HTML-режим';
      syncDesc = 'Страница открыта как локальный файл: правки автоматически сохраняются в localStorage этого браузера. Для записи валидированного feedback.json на стороне проекта откройте страницу через локальный Python-сервер (команда в отчёте).';
    } else if (server.state === 'checking') {
      syncTone = 'badge'; syncBadge = 'проверка';
      syncTitle = 'Подключение к локальному серверу…'; syncDesc = 'Проверяется наличие feedback.json и версия правок.';
    } else if (server.state === 'saving') {
      syncTone = 'badge is-warn'; syncBadge = 'запись';
      syncTitle = 'Записываем feedback.json…'; syncDesc = 'Файл заменяется атомарно после проверки схемы и ревизии.';
    } else if (server.state === 'pending') {
      syncTone = 'badge is-warn'; syncBadge = 'есть правки';
      syncTitle = 'Черновик сохранён в браузере'; syncDesc = 'Автосохранение отправит JSON на локальный сервер через мгновение. Кнопка «Сохранить сейчас» запускает запись сразу.';
    } else if (server.state === 'conflict') {
      syncTone = 'badge is-err'; syncBadge = 'конфликт';
      syncTitle = 'Файл на сервере изменился'; syncDesc = 'Ваши правки сохранены локально и не потеряны. Сервер отклонил запись, потому что feedback.json уже содержит другую ревизию. Выберите, какую версию оставить:';
      syncActions = '<div class="two-buttons"><button type="button" class="btn btn-ghost" data-side-action="take-server">Взять версию сервера</button><button type="button" class="btn btn-primary is-warn" data-side-action="force-local">Оставить мои правки</button></div>';
    } else if (server.state === 'corrupt') {
      syncTone = 'badge is-err'; syncBadge = 'файл повреждён';
      syncTitle = 'feedback.json не прошёл проверку'; syncDesc = 'Сервер не стал перезаписывать повреждённый файл. Можно экспортировать локальную копию или явно разрешить перезапись: прежний файл сначала попадёт в feedback.backups/.';
      syncActions = '<div class="two-buttons"><button type="button" class="btn btn-ghost" data-side-action="export">Экспорт локальной копии</button><button type="button" class="btn btn-primary is-warn" data-side-action="force-corrupt">Перезаписать с копией</button></div>';
    } else if (server.state === 'error') {
      syncTone = 'badge is-err'; syncBadge = 'нет связи';
      syncTitle = 'Локальный сервер не отвечает'; syncDesc = 'Правки остаются в localStorage' + (server.lastError ? ' (' + esc(server.lastError) + ')' : '') + '. Перезапустите сервер и повторите подключение — либо экспортируйте JSON и перенесите его вручную.';
      syncActions = '<button type="button" class="btn btn-ghost btn-wide" data-side-action="retry-server">Повторить подключение</button>';
    } else if (server.state === 'synced') {
      syncTone = 'badge is-success'; syncBadge = server.exists ? 'синхронизировано' : 'сервер готов';
      syncTitle = server.exists ? 'feedback.json сохранён на сервере' : 'Сервер готов к первой записи';
      syncDesc = server.exists ? 'Локальная копия и файл проекта совпадают. Ревизия увеличивается при каждой записи; прежние версии сохраняются в feedback.backups/.' : 'Файл feedback.json ещё не создан: он появится после первого сохранения или правки. Тестовые данные в проект не записываются.';
    } else {
      syncTone = 'badge is-warn'; syncBadge = 'офлайн';
      syncTitle = 'Сервер недоступен'; syncDesc = 'Страница открыта по HTTP, но локальный сервер не отвечает. Используйте экспорт JSON.';
    }
    const statusText = server.state === 'saving' ? 'идёт запись' : (server.state === 'conflict' ? 'нужен выбор' : (server.state === 'error' ? 'ошибка' : (server.state === 'corrupt' ? 'повреждён' : (state.meta.pendingSync ? 'есть локальные правки' : 'синхронизировано'))));
    const cardDirty = state.meta.pendingSync || ['pending', 'saving', 'conflict', 'error', 'corrupt'].indexOf(server.state) >= 0;
    const endpoint = server.transport ? location.protocol + '//' + location.host + '/' : 'index.html (file://)';
    const html = '<div class="side-card">' +
      '<div class="card-top"><span class="eyebrow">Итог ваших решений</span><span class="badge ' + (confirmedCount() > 0 ? 'is-success' : (hasMeaningful(fb) ? 'is-warn' : '')) + '">' + (confirmedCount() > 0 ? 'есть подтверждение' : (hasMeaningful(fb) ? 'есть черновики' : 'ждёт решения')) + '</span></div>' +
      '<h2>Что передать в rustos-gui</h2>' +
      '<p class="side-lead">Только подтверждённые вами пункты считаются выбором. Остальное — черновики и заметки, которые помогают объяснить ваши предпочтения.</p>' +
      selHtml + mixHtml + '</div>' +
      '<div class="side-card sync-card' + (cardDirty ? ' is-dirty' : '') + '" id="syncCard">' +
      '<div class="card-top"><span class="eyebrow">Сохранение и перенос</span><span class="' + syncTone + '" id="syncCardStatus">' + statusText + '</span></div>' +
      '<h2>' + syncTitle + '</h2><div class="sync-block"><p>' + syncDesc + '</p></div>' + syncActions +
      '<div class="sync-paths"><code>' + esc(endpoint) + '</code><code>' + FEEDBACK_FILE + '</code></div>' +
      '<button type="button" class="btn btn-primary btn-wide" data-side-action="save-now">' + icon('check') + 'Сохранить сейчас</button>' +
      '<div class="two-buttons"><button type="button" class="btn btn-ghost" data-side-action="export">Экспорт JSON</button><button type="button" class="btn btn-ghost" data-side-action="import">Импорт JSON</button></div>' +
      '<div class="field-foot"><span>Ревизия файла: <b id="syncRevision">' + (server.revision || fb.revision || 0) + '</b></span><span>Сервер: <span id="syncSavedAt">' + (fb.savedAt ? fmtDateTime(fb.savedAt) : 'ещё не записывался') + '</span></span></div>' +
      '<p class="micro">JSON содержит комментарии ко всем 10 вариантам, избранное, сравнение, отдельный выбор и сборку. Экспорт и импорт работают полностью офлайн.</p></div>' +
      '<div class="side-card"><div class="card-top"><span class="eyebrow">Ваша статистика</span><span class="badge">local</span></div>' +
      '<div class="stat-grid"><div><b>' + commented + ' / 10</b><span>вариантов с комментариями</span></div><div><b>' + fb.favorites.length + '</b><span>в избранном</span></div>' +
      '<div><b>' + fb.compare.length + ' / 4</b><span>в сравнении</span></div><div><b>' + confirmedCount() + '</b><span>подтверждённых итогов</span></div></div></div>' +
      '<p class="side-tip">Импорт проверяет схему и заменяет локальные правки только после вашего подтверждения. Экспортированный JSON можно вложить в сообщение или сохранить как резервную копию.</p>';
    return html;
  }

  function renderSidePane() {
    if (['design', 'mix', 'final'].indexOf(ui.sideTab) < 0) ui.sideTab = 'design';
    let html;
    if (ui.sideTab === 'mix') html = renderMixSide();
    else if (ui.sideTab === 'final') html = renderFinalSide();
    else html = renderDesignSide();
    dom.sidePane.innerHTML = html;
    sideTabsChrome();
    updateFlowSteps();
  }

  function askConfirm(opts) {
    const dlg = document.getElementById('confirmDialog');
    const card = dlg.querySelector('.confirm-card');
    card.classList.remove('is-warn', 'is-danger');
    if (opts.tone === 'warn') card.classList.add('is-warn');
    if (opts.tone === 'danger') card.classList.add('is-danger');
    document.getElementById('confirmIcon').innerHTML = icon(opts.iconName || 'check');
    document.getElementById('confirmEyebrow').textContent = opts.eyebrow || 'Подтверждение';
    document.getElementById('confirmTitle').textContent = opts.title || 'Подтвердить действие?';
    document.getElementById('confirmBody').innerHTML = opts.html || '';
    const ok = document.getElementById('confirmOk');
    ok.textContent = opts.okText || 'Подтвердить';
    ok.className = 'btn ' + (opts.tone === 'warn' || opts.tone === 'danger' ? 'btn-primary is-warn' : 'btn-primary');
    ui.confirmAction = opts.onOk || null;
    if (dlg.open) dlg.close();
    dlg.showModal();
  }
  function quoteHtml(text, emptyText) {
    if (text && text.trim()) return '<div class="confirm-quote">' + esc(text.trim()) + '</div>';
    return '<div class="confirm-quote is-empty">' + (emptyText || 'Комментарий пока не добавлен.') + '</div>';
  }

  function askChooseDesign(id) {
    const d = designById(id);
    const fb = state.feedback;
    const comment = fb.comments[id] || '';
    const prev = fb.selection.confirmed && fb.selection.designId && fb.selection.designId !== id ? '<p>Сейчас подтверждён вариант ' + fb.selection.designId + ' «' + esc(designById(fb.selection.designId).name) + '». Новый выбор заменит его.</p>' : '';
    askConfirm({
      eyebrow: 'Выбор пользователя', title: 'Выбрать «' + d.name + '»?', iconName: 'check', okText: 'Да, подтверждаю выбор',
      html: '<p>Композиция <b>' + d.id + ' · ' + esc(d.name) + '</b> станет вашим выбором для переноса в rustos-gui. ' + prev + '</p>' +
        '<div class="confirm-summary"><dl><dt>Семейство</dt><dd>' + esc(d.family) + '</dd><dt>Плотность</dt><dd>' + esc(d.density) + '</dd><dt>Геометрия</dt><dd>' + esc(d.geometry) + '</dd></dl>' +
        '<p class="micro" style="margin-top:8px;color:#7f9ab0">Ваш комментарий к варианту ' + id + ':</p>' + quoteHtml(comment) + '</div>',
      onOk: function () {
        state.feedback.selection = { designId: id, comment: comment, confirmed: true, confirmedAt: nowIso() };
        state.feedback.activeDesign = id;
        ui.previewMode = 'design';
        resetPreviewUiForActive();
        markDirty();
        renderAll();
        showToast('Вариант ' + id + ' «' + d.name + '» выбран и подтверждён.', 'ok');
      }
    });
  }

  function askConfirmMix() {
    const fb = state.feedback;
    const m = fb.mix;
    if (!mixIsValid(m.sources)) { showToast('Нужны все четыре источника и минимум 3 разные композиции.', 'warn'); return; }
    const distinct = mixUniqueCount(m.sources);
    const summary = MIX_KEYS.map(function (k) {
      return '<dt>' + MIX_LABELS[k].title + '</dt><dd>' + m.sources[k] + ' · ' + esc(designById(m.sources[k]).name) + '</dd>';
    }).join('');
    askConfirm({
      eyebrow: 'Итог сборки', title: 'Подтвердить сборку из ' + distinct + ' композиций?', iconName: 'check', okText: 'Да, подтвердить итог',
      html: '<p>Вы подтверждаете общий вариант для переноса в rustos-gui. В нём объединены четыре части из ' + distinct + ' разных источников.</p>' +
        '<div class="confirm-summary"><dl>' + summary + '</dl><p class="micro" style="margin-top:9px;color:#7f9ab0">Ваш комментарий к сборке:</p>' + quoteHtml(m.comment) + '</div>' +
        '<p style="margin-top:10px">После подтверждения сборка попадёт в <b>feedback.json</b> как выбранный итог. Изменение источников снимет подтверждение.</p>',
      onOk: function () {
        state.feedback.mix.confirmed = true;
        state.feedback.mix.confirmedAt = nowIso();
        ui.previewMode = 'mix';
        resetPreviewUiForActive();
        markDirty();
        renderAll();
        showToast('Сборка из ' + distinct + ' источников подтверждена и сохранена как ваш итог.', 'ok');
      }
    });
  }

  function askResetSelection() {
    askConfirm({
      eyebrow: 'Ваш выбор', title: 'Снять подтверждение выбора?', tone: 'warn', iconName: 'close', okText: 'Снять выбор',
      html: '<p>Подтверждение отдельного варианта будет снято. Комментарии ко всем десяти композициям, избранное и сборка останутся на месте.</p>',
      onOk: function () {
        state.feedback.selection = { designId: null, comment: '', confirmed: false, confirmedAt: null };
        markDirty(); renderAll(); showToast('Подтверждение выбора снято. Комментарии сохранены.', 'ok');
      }
    });
  }
  function unconfirmMix() {
    state.feedback.mix.confirmed = false; state.feedback.mix.confirmedAt = null;
    markDirty(); renderAll(); showToast('Подтверждение сборки снято; источники и комментарий сохранены.', 'ok');
  }
  function askResetMix() {
    const clear = function () {
      state.feedback.mix.sources = { base: null, start: null, tasks: null, tray: null };
      state.feedback.mix.confirmed = false; state.feedback.mix.confirmedAt = null;
      if (ui.previewMode === 'mix') ui.previewMode = 'design';
      resetPreviewUiForActive(); markDirty(); renderAll(); showToast('Источники сборки очищены. Комментарий к сборке сохранён.', 'ok');
    };
    if (state.feedback.mix.confirmed) {
      askConfirm({ eyebrow: 'Сборка', title: 'Сбросить подтверждённые источники?', tone: 'warn', iconName: 'close', okText: 'Сбросить источники',
        html: '<p>Подтверждение сборки и выбранные источники будут очищены. Комментарий к сборке и комментарии к вариантам сохранятся.</p>', onOk: clear });
    } else clear();
  }
  function autofillMix() {
    const pool = markedPool();
    if (pool.length < 3) { showToast('Отметьте минимум 3 разные композиции в избранном или сравнении.', 'warn'); return; }
    const next = { base: pool[0], start: pool[1], tasks: pool[2], tray: pool[3] || pool[0] };
    const hadConfirmed = state.feedback.mix.confirmed;
    state.feedback.mix.sources = next;
    if (hadConfirmed) { state.feedback.mix.confirmed = false; state.feedback.mix.confirmedAt = null; }
    resetPreviewUiForActive(); markDirty(); renderAll();
    showToast('Источники подставлены из отмеченных: ' + MIX_KEYS.map(function (k) { return next[k]; }).join(' / ') + (hadConfirmed ? '. Подтверждение сборки снято.' : '.'), 'ok', 4200);
  }
  function applyMixSource(key, value) {
    if (MIX_KEYS.indexOf(key) < 0) return;
    const nextId = value && isValidId(value) ? value : null;
    if (state.feedback.mix.sources[key] === nextId) return;
    const hadConfirmed = state.feedback.mix.confirmed;
    state.feedback.mix.sources[key] = nextId;
    if (hadConfirmed) { state.feedback.mix.confirmed = false; state.feedback.mix.confirmedAt = null; }
    if (ui.previewMode === 'mix' && !mixIsValid(state.feedback.mix.sources)) ui.previewMode = 'design';
    resetPreviewUiForActive();
    markDirty();
    renderAll();
    const sel = dom.sidePane.querySelector('[data-mix-source="' + key + '"]');
    if (sel) sel.focus({ preventScroll: true });
    if (hadConfirmed) showToast('Источник изменён — подтверждение сборки снято.', 'warn');
  }
  function setPreviewMode(mode) {
    if (mode === 'mix' && !mixIsValid(state.feedback.mix.sources)) {
      showToast('Для сборки нужны минимум 3 разные композиции.', 'warn'); return;
    }
    ui.previewMode = mode;
    resetPreviewUiForActive();
    renderAll();
  }

  async function resolveTakeServer() {
    const checked = server.feedback ? validateFeedback(server.feedback) : { ok: false };
    if (!checked.ok) { showToast('На сервере нет валидной версии для загрузки. Можно оставить свои правки.', 'warn', 4200); return; }
    state.feedback = checked.value;
    state.meta = { baseEtag: server.etag || 'none', baseRevision: server.revision || 0, pendingSync: false };
    server.state = 'synced';
    writeLocal(false);
    resetPreviewUiForActive(); renderAll();
    showToast('Загружена версия с сервера (ревизия ' + (server.revision || 0) + ').', 'ok');
  }
  function askTakeServer() {
    askConfirm({ eyebrow: 'Конфликт версий', title: 'Взять версию с сервера?', tone: 'warn', iconName: 'sync', okText: 'Загрузить версию сервера',
      html: '<p>Локальные несохранённые правки в этом браузере будут заменены содержимым <b>feedback.json</b> с сервера' + (server.revision ? ' (ревизия ' + server.revision + ')' : '') + '.</p><p>Если локальные правки нужны, сначала экспортируйте их или выберите «Оставить мои правки».</p>',
      onOk: resolveTakeServer });
  }
  function askForceLocal() {
    askConfirm({ eyebrow: 'Защита существующих правок', title: 'Оставить мои правки на сервере?', tone: 'warn', iconName: 'shield', okText: 'Перезаписать с резервной копией',
      html: '<p>Ваша локальная версия будет записана в <b>feedback.json</b>. Перед заменой сервер сохранит текущий файл в папку <b>feedback.backups/</b>, чтобы прежние правки можно было восстановить.</p>',
      onOk: async function () { const ok = await syncToServer(true); if (ok) showToast('Ваша версия записана на сервер, прежний файл сохранён в резервной копии.', 'ok'); } });
  }
  function askForceCorrupt() {
    askConfirm({ eyebrow: 'Повреждённый файл', title: 'Перезаписать feedback.json?', tone: 'warn', iconName: 'shield', okText: 'Перезаписать с резервной копией',
      html: '<p>Содержимое <b>feedback.json</b> не прошло проверку схемы. Сервер сначала сохранит повреждённый файл в <b>feedback.backups/</b>, затем запишет валидную локальную версию.</p>',
      onOk: async function () { const ok = await syncToServer(true); if (ok) showToast('Валидный feedback.json записан, повреждённая версия сохранена в резервной копии.', 'ok'); } });
  }

  function renderCompareContent() {
    const fb = state.feedback;
    dom.compareLimitLabel.textContent = fb.compare.length + ' из 4';
    dom.comparePicker.innerHTML = DESIGNS.map(function (d) {
      const on = fb.compare.indexOf(d.id) >= 0;
      const full = !on && fb.compare.length >= 4;
      return '<button type="button" class="compare-chip' + (on ? ' is-on' : '') + '" data-compare-id="' + d.id + '" aria-pressed="' + on + '"' + (full ? ' disabled' : '') + ' title="' + (full ? 'В сравнении уже 4 композиции' : esc(d.name)) + '"><b>' + d.id + '</b> ' + esc(d.family) + '</button>';
    }).join('');
    if (!fb.compare.length) {
      dom.compareBody.innerHTML = '<div class="compare-empty"><div><b>Выберите до четырёх композиций</b><br>Нажмите на чипы выше или откройте превью и нажмите «Сравнить».<br>Миниатюры покажут панели рядом, а таблица — геометрию, плотность и ваши комментарии.</div></div>';
      return;
    }
    dom.compareBody.innerHTML = '<div class="compare-grid">' + fb.compare.map(function (id) {
      const d = designById(id);
      const src = { base: id, start: id, tasks: id, tray: id };
      const miniPreview = createPreviewUI();
      if (id === '10') miniPreview.forceEdge = true;
      const mini = buildScreenHtml(miniPreview, src, { inert: true });
      const comment = (fb.comments[id] || '').trim();
      return '<article class="compare-item" data-compare-item="' + id + '">' +
        '<div class="compare-screen-wrap">' + mini + '</div>' +
        '<div class="compare-item-head"><div><span class="idx">Композиция ' + id + '</span><h3>' + esc(d.name) + '</h3></div>' +
        '<button type="button" class="compare-remove" data-compare-action="remove" data-compare-design="' + id + '" aria-label="Убрать ' + id + ' из сравнения" title="Убрать из сравнения">' + icon('close') + '</button></div>' +
        '<dl class="compare-specs"><dt>Семейство</dt><dd>' + esc(d.family) + ' · ' + esc(d.accent) + '</dd>' +
        '<dt>Плотность</dt><dd>' + esc(d.density) + '</dd>' +
        '<dt>Основа</dt><dd>' + esc(d.geometry) + '</dd>' +
        '<dt>Задачи</dt><dd>' + esc(d.tasksDesc) + '</dd>' +
        '<dt>Ваш комментарий</dt><dd>' + (comment ? esc(comment) : '— пока без комментария') + '</dd></dl>' +
        '<div class="compare-actions"><button type="button" class="btn btn-sm btn-ghost" data-compare-action="open" data-compare-design="' + id + '">Открыть в студии</button>' +
        '<button type="button" class="btn btn-sm btn-primary" data-compare-action="choose" data-compare-design="' + id + '">' + icon('check') + 'Выбрать ' + id + '</button></div></article>';
    }).join('') + '</div>';
  }
  function openCompareDialog() {
    const fb = state.feedback;
    const active = fb.activeDesign;
    if (ui.previewMode === 'design' && fb.compare.indexOf(active) < 0) {
      if (fb.compare.length < 4) { fb.compare.push(active); markDirty(); renderGallery(); renderSidePane(); }
      else showToast('В сравнении уже 4 композиции. Уберите одну, чтобы добавить ' + active + '.', 'warn', 3800);
    }
    renderCompareContent();
    if (!dom.compareDialog.open) dom.compareDialog.showModal();
  }
  function toggleCompare(id) {
    if (!isValidId(id)) return;
    const fb = state.feedback;
    const idx = fb.compare.indexOf(id);
    if (idx >= 0) fb.compare.splice(idx, 1);
    else if (fb.compare.length >= 4) { showToast('В сравнении можно держать не более 4 композиций.', 'warn'); return; }
    else fb.compare.push(id);
    markDirty(); renderGallery(); renderSidePane();
    if (dom.compareDialog.open) renderCompareContent();
  }
  function toggleFavorite(id) {
    if (!isValidId(id)) return;
    const fb = state.feedback;
    const idx = fb.favorites.indexOf(id);
    if (idx >= 0) fb.favorites.splice(idx, 1); else fb.favorites.push(id);
    markDirty(); renderGallery(); renderSidePane();
    const star = dom.galleryList.querySelector('[data-star="' + id + '"]');
    if (star) star.focus({ preventScroll: true });
  }
  function setActiveDesign(id) {
    if (!isValidId(id)) return;
    state.feedback.activeDesign = id;
    ui.previewMode = 'design';
    ui.sideTab = 'design';
    resetPreviewUiForActive();
    markDirty();
    renderAll();
  }
  function stepDesign(delta) {
    const idx = DESIGNS.findIndex(function (d) { return d.id === state.feedback.activeDesign; });
    const next = (idx + delta + DESIGNS.length) % DESIGNS.length;
    setActiveDesign(DESIGNS[next].id);
  }
  function selectSideTab(tab) {
    if (['design', 'mix', 'final'].indexOf(tab) < 0) return;
    ui.sideTab = tab;
    renderSidePane();
  }

  function exportFeedback() {
    const checked = validateFeedback(state.feedback);
    const payload = checked.ok ? checked.value : clone(state.feedback);
    const iso = new Date().toISOString().slice(0, 16);
    const stamp = iso.replace('T', '-').replace(':', '');
    const blob = new Blob([JSON.stringify(payload, null, 2) + '\n'], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url; a.download = 'rustos-taskbar-feedback-' + stamp + '.json';
    a.style.display = 'none';
    document.body.appendChild(a);
    a.click();
    setTimeout(function () { if (a.parentNode) a.parentNode.removeChild(a); URL.revokeObjectURL(url); }, 1600);
    showToast('Экспортирован JSON: комментарии, избранное, выбор и сборка. Файл можно импортировать офлайн.', 'ok', 4300);
  }
  function applyImportedFeedback(imported) {
    editSeq++;
    state.feedback = clone(imported);
    state.feedback.revision = 0;
    state.feedback.savedAt = null;
    state.feedback.updatedAt = nowIso();
    state.meta = {
      baseEtag: server.transport ? (server.etag || 'none') : 'none',
      baseRevision: server.revision || 0,
      pendingSync: true
    };
    ui.sideTab = 'design'; ui.previewMode = 'design'; ui.filter = 'all';
    resetPreviewUiForActive();
    writeLocal(true);
    if (server.transport && ['synced', 'pending', 'error', 'offline'].indexOf(server.state) >= 0) {
      server.state = 'pending'; scheduleAutoSync();
    }
    renderAll();
    updateTopStatus();
    showToast('JSON импортирован и сохранён в браузере. Локальная копия отправится на сервер автоматически.', 'ok', 4600);
  }
  function handleImportFile(file) {
    if (!file) return;
    if (file.size > 512 * 1024) { showToast('Импорт отклонён: файл больше 512 КБ.', 'err', 4500); return; }
    file.text().then(function (text) {
      let raw;
      try { raw = JSON.parse(text); }
      catch (e) { showToast('Импорт отклонён: файл не является корректным JSON.', 'err', 4800); return; }
      const checked = validateFeedback(raw);
      if (!checked.ok) {
        showToast('Импорт отклонён: ' + checked.errors[0] + (checked.errors.length > 1 ? ' (всего ошибок: ' + checked.errors.length + ')' : ''), 'err', 5600);
        return;
      }
      const fb = checked.value;
      const comments = DESIGNS.filter(function (d) { return (fb.comments[d.id] || '').trim(); }).length;
      const summary = '<p>Файл прошёл проверку схемы <code>' + SCHEMA + '</code>. Импорт заменит текущие правки в этом браузере после вашего подтверждения.</p>' +
        '<div class="confirm-summary"><dl><dt>Композиция</dt><dd>' + fb.activeDesign + ' · ' + esc(designById(fb.activeDesign).name) + '</dd>' +
        '<dt>Комментарии</dt><dd>' + comments + ' из 10 заполнено</dd><dt>Избранное</dt><dd>' + (fb.favorites.length ? fb.favorites.join(', ') : 'пусто') + '</dd>' +
        '<dt>Сравнение</dt><dd>' + (fb.compare.length ? fb.compare.join(', ') : 'пусто') + '</dd>' +
        '<dt>Одиночный выбор</dt><dd>' + (fb.selection.confirmed ? fb.selection.designId + ' · подтверждён' : 'не подтверждён') + '</dd>' +
        '<dt>Сборка</dt><dd>' + (fb.mix.confirmed ? mixUniqueCount(fb.mix.sources) + ' источника · подтверждена' : 'не подтверждена') + '</dd></dl></div>';
      askConfirm({ eyebrow: 'Импорт JSON', title: 'Заменить текущие правки?', tone: 'warn', iconName: 'download', okText: 'Импортировать и сохранить', html: summary,
        onOk: function () { applyImportedFeedback(fb); } });
    }).catch(function () {
      showToast('Не удалось прочитать выбранный файл.', 'err', 4500);
    });
  }

  async function handleSideAction(action) {
    const fb = state.feedback;
    const active = fb.activeDesign;
    if (action === 'fav') { toggleFavorite(active); return; }
    if (action === 'compare') { toggleCompare(active); return; }
    if (action === 'choose') { askChooseDesign(active); return; }
    if (action === 'save-comment') {
      const badge = document.getElementById('commentState');
      if (badge) { badge.textContent = 'сохраняю…'; badge.className = 'badge is-teal'; }
      await saveNow();
      const box = dom.sidePane.querySelector('[data-comment]');
      if (box) {
        const val = box.value;
        if (fb.comments[active] === val) {
          const b = document.getElementById('commentState');
          if (b) { b.textContent = val.trim() ? 'сохранён' : 'пусто'; b.className = 'badge ' + (val.trim() ? 'is-success' : ''); }
        }
      }
      updateSyncCardDom();
      return;
    }
    if (action === 'autofill-mix') { autofillMix(); return; }
    if (action === 'reset-mix') { askResetMix(); return; }
    if (action === 'preview-mix') { setPreviewMode('mix'); dom.stageCard.scrollIntoView({ behavior: 'smooth', block: 'center' }); return; }
    if (action === 'confirm-mix') { askConfirmMix(); return; }
    if (action === 'unconfirm-mix') { unconfirmMix(); return; }
    if (action === 'save-mix-comment') {
      await saveNow();
      const box = dom.sidePane.querySelector('[data-mix-comment]');
      if (box && state.feedback.mix.comment === box.value) {
        const foot = box.closest('.side-card').querySelector('.field-foot span');
        if (foot) foot.textContent = state.feedback.mix.confirmedAt ? 'Подтверждено ' + fmtDateTime(state.feedback.mix.confirmedAt) : 'Комментарий сохранён';
      }
      return;
    }
    if (action === 'open-mix') {
      if (!mixIsValid(fb.mix.sources)) return;
      ui.previewMode = 'mix'; ui.sideTab = 'mix'; resetPreviewUiForActive(); renderAll();
      dom.stageCard.scrollIntoView({ behavior: 'smooth', block: 'center' });
      return;
    }
    if (action === 'go-mix') { selectSideTab('mix'); return; }
    if (action === 'open-selected') {
      if (!fb.selection.designId) return;
      setActiveDesign(fb.selection.designId);
      dom.stageCard.scrollIntoView({ behavior: 'smooth', block: 'center' });
      return;
    }
    if (action === 'choose-selected') { if (fb.selection.designId) askChooseDesign(fb.selection.designId); return; }
    if (action === 'reset-selection') { askResetSelection(); return; }
    if (action === 'save-now') { await saveNow(); renderSidePane(); updateTopStatus(); return; }
    if (action === 'export') { exportFeedback(); return; }
    if (action === 'import') { dom.importFile.click(); return; }
    if (action === 'take-server') { askTakeServer(); return; }
    if (action === 'force-local') { askForceLocal(); return; }
    if (action === 'force-corrupt') { askForceCorrupt(); return; }
    if (action === 'retry-server') {
      await initServer();
      renderSidePane();
      if (server.state === 'synced' || server.state === 'pending') showToast('Связь с локальным сервером восстановлена.', 'ok');
      return;
    }
  }

  function enterPreviewFullscreen() {
    document.body.classList.add('is-preview-fullscreen');
    const btn = document.getElementById('exitFullscreenBtn');
    if (btn) btn.focus({ preventScroll: true });
  }
  function exitPreviewFullscreen() {
    document.body.classList.remove('is-preview-fullscreen');
    const btn = document.getElementById('fullscreenBtn');
    if (btn) btn.focus({ preventScroll: true });
  }
  function tickClockText() {
    const now = new Date();
    document.querySelectorAll('[data-clock-time]').forEach(function (el) { el.textContent = timeText(now); });
    document.querySelectorAll('[data-clock-date]').forEach(function (el) { el.textContent = dateShort(now); });
    document.querySelectorAll('[data-clock-full]').forEach(function (el) { el.textContent = dateLong(now); });
  }

  function bindStaticEvents() {
    dom.galleryList.addEventListener('click', function (e) {
      const reset = e.target.closest('[data-filter-reset]');
      if (reset) { ui.filter = 'all'; renderGallery(); return; }
      const star = e.target.closest('[data-star]');
      if (star) { toggleFavorite(star.getAttribute('data-star')); return; }
      const pick = e.target.closest('[data-pick]');
      if (pick) { setActiveDesign(pick.getAttribute('data-pick')); }
    });
    document.querySelectorAll('.filter-chip').forEach(function (btn) {
      btn.addEventListener('click', function () { ui.filter = btn.getAttribute('data-filter'); renderGallery(); });
    });
    document.querySelectorAll('.side-tab').forEach(function (btn) {
      btn.addEventListener('click', function () { selectSideTab(btn.getAttribute('data-side-tab')); });
    });
    dom.prevBtn.addEventListener('click', function () { stepDesign(-1); });
    dom.nextBtn.addEventListener('click', function () { stepDesign(1); });
    dom.modeDesignBtn.addEventListener('click', function () { setPreviewMode('design'); });
    dom.modeMixBtn.addEventListener('click', function () { setPreviewMode('mix'); });
    dom.fullscreenBtn.addEventListener('click', enterPreviewFullscreen);
    dom.exitFullscreenBtn.addEventListener('click', exitPreviewFullscreen);
    dom.edgeDemoBtn.addEventListener('click', function () {
      previewUI.forceEdge = !previewUI.forceEdge;
      if (!previewUI.forceEdge) previewUI.edgeHot = false;
      updateEdgeUi();
      showToast(previewUI.forceEdge ? 'Реакция края закреплена: панель остаётся раскрытой, пока вы не снимете фиксацию.' : 'Реакция края возвращена к живому отслеживанию указателя.', 'ok', 2800);
    });
    dom.compareNowBtn.addEventListener('click', openCompareDialog);
    dom.compareClearBtn.addEventListener('click', function () {
      if (!state.feedback.compare.length) return;
      state.feedback.compare = [];
      markDirty(); renderGallery(); renderSidePane(); renderCompareContent();
      showToast('Сравнение очищено. Избранное и комментарии сохранены.', 'ok');
    });
    dom.comparePicker.addEventListener('click', function (e) {
      const chip = e.target.closest('[data-compare-id]');
      if (chip && !chip.disabled) toggleCompare(chip.getAttribute('data-compare-id'));
    });
    dom.compareBody.addEventListener('click', function (e) {
      const btn = e.target.closest('[data-compare-action]');
      if (!btn) return;
      const action = btn.getAttribute('data-compare-action');
      const id = btn.getAttribute('data-compare-design');
      if (action === 'remove') { toggleCompare(id); return; }
      if (action === 'open') { dom.compareDialog.close(); setActiveDesign(id); dom.stageCard.scrollIntoView({ behavior: 'smooth', block: 'center' }); return; }
      if (action === 'choose') { dom.compareDialog.close(); askChooseDesign(id); }
    });
    dom.helpBtn.addEventListener('click', function () { if (!dom.helpDialog.open) dom.helpDialog.showModal(); });
    dom.importBtn.addEventListener('click', function () { dom.importFile.click(); });
    dom.exportBtn.addEventListener('click', exportFeedback);
    dom.importFile.addEventListener('change', function () {
      const file = dom.importFile.files && dom.importFile.files[0];
      dom.importFile.value = '';
      if (file) handleImportFile(file);
    });
    dom.serverPill.addEventListener('click', function () {
      if (!server.transport) {
        showToast('Это автономный HTML: правки уже сохраняются в localStorage. Для записи feedback.json запустите python3 ui-lab/taskbar/server.py и откройте http://127.0.0.1:8765/ в этом же браузере.', 'warn', 6500);
      } else if (['conflict', 'corrupt', 'error'].indexOf(server.state) >= 0) {
        ui.sideTab = 'final'; renderSidePane();
        showToast(server.state === 'conflict' ? 'Выберите версию во вкладке «Итог»: локальные правки сохранены.' : (server.state === 'corrupt' ? 'Файл повреждён; действие — во вкладке «Итог».' : 'Проверьте вкладку «Итог» и повторите подключение.'), 'warn', 4200);
      } else if (server.state === 'pending') {
        saveNow().then(renderSidePane);
      } else if (server.state === 'synced') {
        checkServerForUpdates();
        showToast(server.exists ? 'Синхронизировано с сервером, ревизия ' + server.revision + '.' : 'Сервер готов. Файл feedback.json появится после первого сохранения.', 'ok');
      } else if (server.state === 'offline') {
        initServer();
      }
    });
    dom.sidePane.addEventListener('click', function (e) {
      const btn = e.target.closest('[data-side-action]');
      if (!btn || btn.disabled) return;
      handleSideAction(btn.getAttribute('data-side-action')).catch(function (err) {
        showToast('Не удалось выполнить действие: ' + (err && err.message ? err.message : String(err)), 'err', 5200);
      });
    });
    dom.sidePane.addEventListener('input', function (e) {
      const t = e.target;
      if (t.matches && t.matches('[data-comment]')) {
        const id = t.getAttribute('data-comment');
        if (!isValidId(id)) return;
        state.feedback.comments[id] = t.value;
        const count = document.getElementById('commentCount');
        if (count) count.textContent = t.value.length + ' / ' + MAX_COMMENT;
        const badge = document.getElementById('commentState');
        if (badge) { badge.textContent = 'черновик'; badge.className = 'badge is-warn'; }
        markDirty();
      } else if (t.matches && t.matches('[data-mix-comment]')) {
        state.feedback.mix.comment = t.value;
        const count = document.getElementById('mixCommentCount');
        if (count) count.textContent = t.value.length + ' / ' + MAX_COMMENT;
        markDirty();
      }
    });
    dom.sidePane.addEventListener('change', function (e) {
      const t = e.target;
      if (t.matches && t.matches('[data-mix-source]')) {
        applyMixSource(t.getAttribute('data-mix-source'), t.value);
      }
    });

    dom.confirmForm.addEventListener('submit', function (e) {
      e.preventDefault();
      const fn = ui.confirmAction;
      ui.confirmAction = null;
      if (dom.confirmDialog.open) dom.confirmDialog.close();
      if (typeof fn === 'function') {
        Promise.resolve().then(fn).catch(function (err) {
          showToast('Ошибка подтверждённого действия: ' + (err && err.message ? err.message : String(err)), 'err', 5200);
        });
      }
    });
    dom.confirmCancel.addEventListener('click', function () { ui.confirmAction = null; dom.confirmDialog.close(); });
    dom.confirmDialog.addEventListener('cancel', function () { ui.confirmAction = null; });
    document.querySelectorAll('[data-close-dialog]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        const dlg = document.getElementById(btn.getAttribute('data-close-dialog'));
        if (dlg && dlg.open) dlg.close();
      });
    });
    [dom.compareDialog, dom.helpDialog, dom.confirmDialog].forEach(function (dlg) {
      dlg.addEventListener('click', function (e) {
        if (e.target === dlg) {
          if (dlg === dom.confirmDialog) ui.confirmAction = null;
          dlg.close();
        }
      });
    });
    document.addEventListener('keydown', function (e) {
      if (document.querySelector('dialog[open]')) return;
      if (e.key === 'Escape' && document.body.classList.contains('is-preview-fullscreen')) {
        e.preventDefault(); exitPreviewFullscreen(); return;
      }
      const ae = document.activeElement;
      if (ae && (['INPUT', 'TEXTAREA', 'SELECT'].indexOf(ae.tagName) >= 0 || ae.isContentEditable)) return;
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      if (e.key === 'ArrowLeft') { e.preventDefault(); stepDesign(-1); }
      else if (e.key === 'ArrowRight') { e.preventDefault(); stepDesign(1); }
    });
    document.addEventListener('visibilitychange', function () {
      if (!document.hidden) checkServerForUpdates();
    });
    window.addEventListener('focus', function () { checkServerForUpdates(); });
  }

  function init() {
    document.body.insertAdjacentHTML('afterbegin', buildSprite());
    dom.galleryList = document.getElementById('galleryList');
    dom.stageCard = document.getElementById('stageCard');
    dom.previewScreen = document.getElementById('previewScreen');
    dom.sidePane = document.getElementById('sidePane');
    dom.prevBtn = document.getElementById('prevBtn');
    dom.nextBtn = document.getElementById('nextBtn');
    dom.modeDesignBtn = document.getElementById('modeDesignBtn');
    dom.modeMixBtn = document.getElementById('modeMixBtn');
    dom.edgeDemoBtn = document.getElementById('edgeDemoBtn');
    dom.fullscreenBtn = document.getElementById('fullscreenBtn');
    dom.exitFullscreenBtn = document.getElementById('exitFullscreenBtn');
    dom.compareNowBtn = document.getElementById('compareNowBtn');
    dom.compareDialog = document.getElementById('compareDialog');
    dom.comparePicker = document.getElementById('comparePicker');
    dom.compareBody = document.getElementById('compareBody');
    dom.compareLimitLabel = document.getElementById('compareLimitLabel');
    dom.compareClearBtn = document.getElementById('compareClearBtn');
    dom.confirmDialog = document.getElementById('confirmDialog');
    dom.confirmForm = document.getElementById('confirmForm');
    dom.confirmCancel = document.getElementById('confirmCancel');
    dom.importFile = document.getElementById('importFile');
    dom.helpDialog = document.getElementById('helpDialog');
    dom.helpBtn = document.getElementById('helpBtn');
    dom.importBtn = document.getElementById('importBtn');
    dom.exportBtn = document.getElementById('exportBtn');
    dom.serverPill = document.getElementById('serverPill');

    const local = readLocal();
    if (local && !local.corrupt) {
      state.feedback = local.feedback;
      state.meta = { baseEtag: local.baseEtag || 'none', baseRevision: local.baseRevision || 0, pendingSync: !!local.pendingSync };
      state.localSavedAt = local.savedLocallyAt;
      state.localRestored = true;
    } else if (local && local.corrupt) {
      state.localCorrupt = true;
    }
    const checked = validateFeedback(state.feedback);
    state.feedback = checked.ok ? checked.value : defaultFeedback();
    server.transport = isHttpLoopback();
    server.state = server.transport ? 'checking' : 'offline';
    previewUI = createPreviewUI();
    ui.filter = 'all'; ui.sideTab = 'design'; ui.previewMode = 'design';
    previewScreen = dom.previewScreen;
    initPreviewEvents();
    bindStaticEvents();
    if (state.localRestored) {
      setLocalStatus(state.meta.pendingSync ? 'saving' : 'saved', state.meta.pendingSync ? 'Есть локальные правки' : 'Восстановлено из localStorage');
    } else if (state.localCorrupt) {
      setLocalStatus('error', 'Черновик localStorage повреждён');
    } else {
      setLocalStatus('ready', 'Готово');
    }
    renderAll();
    if (state.localCorrupt) showToast('Черновик localStorage повреждён и не загружен. Серверный feedback.json не изменялся.', 'warn', 5500);
    initServer();
    setInterval(tickClockText, 20000);
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
