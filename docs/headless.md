# AccordCode в скриптах

`--print` выполняет один запрос. Передайте текст аргументом или укажите
`-`, чтобы прочитать stdin до EOF. Входные данные должны быть в UTF-8.
Лимит stdin составляет 32 КиБ вместе с JSON-разметкой.

```sh
accordcode --print 'Объясни структуру проекта' --plan --output-format json
printf '%s\n' 'Проверь README' | accordcode --print - --plan
printf '%s\n' '{"type":"user","content":"Проверь README"}' \
  '{"type":"user","message":{"role":"user","content":"Ответь кратко"}}' |
  accordcode --print - --input-format stream-json --output-format stream-json --plan
```

По умолчанию stdin читается как текст. С `--input-format stream-json`
каждая непустая строка должна содержать один объект типа `user` с непустым
текстом в `content` или `message.content`. Если указана роль сообщения, она
должна быть `user`. Тексты объединяются через перевод строки и отправляются
одним запросом после EOF. При ошибке чтения запрос не отправляется.

`--output-format` определяет содержимое stdout.

- `text` (по умолчанию) выводит итоговый ответ.
- `json` выводит один объект с полями `type` (`result`), `session_id` и `result`.
- `stream-json` выводит по одному объекту на строку. События `text_delta`
  содержат `text`, а `tool_start` и `tool_result` содержат `id` и `name`.
  У `tool_result` также есть `is_error` и `duration_ms` (может быть null).
  Последняя строка при успехе совпадает по формату с `json`. Финальный
  ответ не нужно прибавлять к уже показанным фрагментам.

Ошибки выводятся в stderr. Проверяйте код завершения процесса, поскольку
при ошибке поток может закончиться до события `result`.
