# Автодополнение AccordCode

Выполните команды для своей оболочки из корня репозитория. Скрипты
подсказывают команды, включая `tasks resume` и `tasks clean`, флаги, каталоги,
операции `connections`, полный список инструментов для `--tools` и форматы
ввода и вывода. Они не читают историю
сеансов и не вызывают API. Операции `connections backup <path>` и
`connections restore <path>` дополняются путями к файлам. Интерактивная команда
`/sessions delete <id> --confirm` требует отдельного подтверждения.

## Bash

Для текущего терминала выполните `source completions/accordcode.bash`.
Для постоянной установки с bash-completion:

```bash
install -Dm644 completions/accordcode.bash ~/.local/share/bash-completion/completions/accordcode
```

## Zsh

```zsh
install -Dm644 completions/_accordcode ~/.zfunc/_accordcode
```

Добавьте `fpath=(~/.zfunc $fpath)` в `~/.zshrc` до вызова `compinit`.
Если инициализации ещё нет, следом добавьте `autoload -Uz compinit && compinit`.

## Fish

```fish
install -Dm644 completions/accordcode.fish ~/.config/fish/completions/accordcode.fish
```

В новом терминале наберите `accordcode --print - --input-format ` и нажмите
Tab. Для ввода доступны `text` и `stream-json`, а для `--output-format`
также `json`.
