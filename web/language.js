(() => {
  const ru = new Map(Object.entries({
    "New": "Создать", "New task": "Новая задача", "New session": "Новый сеанс",
    "Folders": "Папки", "Open folder": "Открыть папку", "Open project": "Открыть проект",
    "New window": "Новое окно", "Search": "Поиск", "Search sessions": "Поиск по сеансам",
    "Search tasks": "Поиск задач", "No matches": "Ничего не найдено", "No sessions yet.": "Сеансов пока нет.", "No tasks yet": "Задач пока нет",
    "Settings": "Настройки", "Language": "Язык", "Setup": "Конфигурация", "Help": "Помощь",
    "Quit AccordCode": "Выйти из AccordCode", "Connections": "Подключения", "Disconnect": "Отключиться",
    "Model": "Модель", "Mode": "Режим", "Permissions": "Разрешения", "No models configured": "Нет моделей",
    "Hide sidebar": "Скрыть боковую панель", "Show sidebar": "Показать боковую панель",
    "Previous session": "Предыдущий сеанс", "Next session": "Следующий сеанс",
    "Minimize": "Свернуть", "Maximize": "Развернуть", "Close": "Закрыть",
    "Fork": "Создать копию", "Fork this session": "Создать копию сеанса",
    "What’s up next?": "Что будем делать?", "Describe a task or ask a question": "Опишите задачу или задайте вопрос",
    "Type a message": "Напишите сообщение", "Insert text file": "Вставить текстовый файл",
    "Insert text file (32 KiB per prompt)": "Вставить текстовый файл (до 32 КиБ на запрос)",
    "The entire prompt must fit in 32 KiB.": "Размер запроса с вложениями не должен превышать 32 КиБ.",
    "Attach UTF-8 text only": "Выберите текстовый файл в кодировке UTF-8",
    "Task unavailable in this folder": "Задача недоступна в этой папке",
    "Cancel": "Отмена", "Save": "Сохранить", "Save failed": "Ошибка сохранения", "Saving…": "Сохранение…",
    "Appearance": "Оформление", "Default mode": "Режим по умолчанию", "Send with Enter": "Отправлять по Enter",
    "Show environment in wide windows": "Показывать окружение в широких окнах",
    "Theme": "Тема", "Dark": "Тёмная", "Light": "Светлая", "Dim": "Приглушённая", "Font size": "Размер шрифта",
    "Transcript": "Переписка", "Normal": "Обычная", "Compact": "Компактная", "Expanded": "Подробная",
    "Folder": "Папка", "Local instructions": "Локальные инструкции", "Trusted": "Доверенные", "Disabled": "Отключены", "Sandbox": "Песочница",
    "Manage API connections in the terminal with /connections.": "Для настройки API в терминале используйте /connections.",
    "Start Council in a new task. Continue a previous review from its saved history.": "Запустите совет в новой задаче. Чтобы продолжить проверку, откройте её в истории.",
    "Review a plan and confirm edits before applying them.": "Проверьте план и подтвердите правки перед их применением.",
    "The planner and critic review your task without editing files.": "Планировщик и критик разберут задачу без изменения файлов.",
    "Continue the previous Council task from the last recorded result.": "Продолжи задачу совета с последнего сохранённого результата.",
    "Context": "Контекст", "Input": "Вход", "Output": "Выход", "Cached input": "Из кэша", "Limit": "Лимит",
    "Messages": "Сообщения", "Tool calls": "Вызовы инструментов", "Cost": "Стоимость", "in": "вх.", "out": "вых.", "tokens": "токенов",
    "Context: provider usage unavailable": "Контекст: провайдер не сообщил расход", "No connection": "Нет подключения",
    "View diff": "Показать изменения", "Instructions": "Инструкции", "New line": "Новая строка",
    "Work": "Работа", "Thinking": "Размышления", "Running…": "Выполняется…",
    "Message": "Сообщение", "Send": "Отправить", "Stop": "Стоп", "Local": "Локально",
    "Plan · read only": "План · только чтение", "Confirm edits": "Подтверждать правки",
    "Council · review": "Совет · проверка", "Council · confirm edits": "Совет · подтверждать правки",
    "Planner & critic": "Планировщик и критик", "Start Council review": "Запустить проверку советом",
    "Continue in context": "Продолжить с контекстом", "Add instructions": "Добавить инструкции",
    "Advanced": "Дополнительно", "Run limit": "Лимит запуска", "20000 or $2.50": "20000 или $2.50",
    "Leave blank for no limit. Usage is checked after each response. Dollar limits require known model prices.":
      "Пусто — без лимита. Расход проверяется после ответа. Сумма учитывается только для моделей с известной ценой.",
    "Environment": "Окружение", "Toggle environment": "Показать или скрыть окружение",
    "Open another project…": "Открыть другой проект…", "Manage connections…": "Управление подключениями…",
    "Usage": "Расход", "Changes": "Изменения", "No diffs in this task": "В этой задаче нет изменений",
    "Ready": "Готово", "Generating…": "Генерация…", "Stopping…": "Остановка…",
  }));
  const en = new Map([...ru].map(([key, value]) => [value, key]));
  window.uiText = text => (document.documentElement.lang === "ru" ? ru : en).get(text) ?? text;

  // Only fixed controls. Never translate paths, session names, models or message contents.
  const controls = [
    "[data-ui]", ".rail button", ".work-mark", "#new-chat", "#search", ".nav a", "#logout",
    "#account-menu button", "#account-menu a", "#account-menu button span", "#account-menu a span", "#sidebar h3", ".folders-title", "#open-sidebar", "#fork", "#details",
    ".controls a", "#advanced", ".limits label", "#budget", "#limit-help", "#resume",
    ".compose-area > h1", "#attach", "#prompt-input", "#send-btn", "#stop-btn",
    ".local", "#model-select", "#mode-select", "#mode-select option", ".suggestions button",
    "#environment h3", "#environment a", "#environment section:first-child p:first-of-type",
    "#status-stat", "#changes",
  ].join(",");
  window.setLanguage = lang => {
    document.documentElement.lang = lang === "ru" ? "ru" : "en";
    for (const element of document.querySelectorAll(controls)) {
      for (const node of element.childNodes) {
        if (node.nodeType !== Node.TEXT_NODE) continue;
        const key = node.data.trim();
        const translated = window.uiText(key);
        if (translated !== key) node.data = node.data.replace(key, translated);
      }
      for (const attr of ["placeholder", "aria-label", "title"]) {
        const value = element.getAttribute(attr);
        if (value && window.uiText(value) !== value) element.setAttribute(attr, window.uiText(value));
      }
    }
  };
})();
