/* Native clarification card: untrusted model text is always rendered as text,
 * and selecting an option never submits or grants a tool permission. */
(function (root) {
  "use strict";

  function create({api, active, status, scroll, text = s => s}) {
    let current = null, sequence = 0;
    const closed = new Set();
    const tr = (en, ru) => {
      const t = text(en);
      return t !== en ? t : (document.documentElement.lang || "").toLowerCase().startsWith("ru") ? ru : en;
    };
    const keyOf = q => [q.session_id, q.prompt_id, q.request_id].join(":");
    const path = q => "/sessions/" + encodeURIComponent(q.session_id);
    const valid = q => q && typeof q.session_id === "string" && typeof q.prompt_id === "string" &&
      typeof q.request_id === "string" && /^question-[a-zA-Z0-9_-]{1,96}$/.test(q.request_id) &&
      typeof q.question === "string" && q.question.trim() &&
      q.question.length <= 4800 && Array.isArray(q.options) && q.options.length >= 2 && q.options.length <= 5 &&
      q.options.every(o => o && typeof o.label === "string" && o.label.trim() && o.label.length <= 360 &&
        (o.description === undefined || (typeof o.description === "string" && o.description.length <= 960)));
    const live = q => active(q.session_id, q.prompt_id) && !closed.has(keyOf(q));
    const element = (tag, cls, content) => {
      const node = document.createElement(tag);
      if (cls) node.className = cls;
      if (content !== undefined) node.textContent = content;
      return node;
    };
    function rememberClosed(q) {
      closed.add(keyOf(q));
      if (closed.size > 64) closed.delete(closed.values().next().value);
    }
    function clear() {
      sequence++;
      if (current) current.form.remove();
      current = null;
    }
    function finish(q) {
      rememberClosed(q);
      if (current?.key === keyOf(q)) {
        const wasLive = active(q.session_id, q.prompt_id);
        clear();
        if (wasLive) status(tr("Generating…", "Генерация…"));
      }
    }
    function matching(detail, q) {
      const pending = detail?.running?.pending_question;
      return detail?.running?.prompt_id === q.prompt_id &&
        pending?.session_id === q.session_id && pending?.request_id === q.request_id;
    }
    function mount(q, target) {
      if (!valid(q) || !live(q) || !target?.isConnected) return;
      const key = keyOf(q);
      if (current?.key === key && current.form.isConnected) return;
      clear();
      const form = element("form", "accord-question");
      form.dataset.questionRequestId = q.request_id;
      form.setAttribute("aria-label", tr("Question from agent", "Вопрос агента"));
      const heading = element("div", "accord-question-kicker", tr("Question from agent", "Вопрос агента"));
      const prompt = element("div", "accord-question-prompt", q.question);
      const group = element("fieldset", "accord-question-options");
      const legend = element("legend", "accord-question-legend", tr("Choose an answer", "Выберите ответ"));
      group.append(legend);
      const radioName = "question-" + q.request_id;
      const radios = [];
      q.options.forEach((choice, index) => {
        const row = element("label", "accord-question-option");
        const radio = element("input");
        radio.type = "radio";
        radio.name = radioName;
        radio.value = String(index);
        radios.push(radio);
        const info = element("span", "accord-question-option-info");
        info.append(element("strong", "", choice.label));
        if (choice.description) info.append(element("small", "", choice.description));
        row.append(radio, info);
        group.append(row);
      });
      const customRow = element("label", "accord-question-option accord-question-custom-choice");
      const custom = element("input");
      custom.type = "radio";
      custom.name = radioName;
      custom.value = "custom";
      radios.push(custom);
      customRow.append(custom, element("span", "", tr("Other answer", "Свой вариант")));
      group.append(customRow);
      const answer = element("textarea", "accord-question-answer");
      answer.rows = 2;
      answer.maxLength = 2000;
      answer.placeholder = tr("Type your answer…", "Введите свой ответ…");
      answer.setAttribute("aria-label", tr("Other answer", "Свой вариант"));
      const feedback = element("div", "accord-question-feedback");
      feedback.setAttribute("role", "status");
      const footer = element("div", "accord-question-footer");
      const caution = element("small", "accord-question-note", tr(
        "Sent to the model. No secrets. This does not approve actions.",
        "Ответ сохранится в чате и отправится модели. Без секретов; это не разрешение на действия."
      ));
      const submit = element("button", "accord-question-submit", tr("Reply", "Ответить"));
      submit.type = "submit";
      submit.disabled = true;
      footer.append(caution, submit);
      form.append(heading, prompt, group, answer, feedback, footer);
      target.append(form);
      current = {key, form, sending: false, q};
      status(tr("Waiting for your answer", "Ожидает ваш ответ"));
      const allowed = () => current?.key === key && form.isConnected && live(q);
      const check = () => {
        const chosen = radios.find(r => r.checked);
        submit.disabled = !allowed() || !!current?.sending || !chosen || (chosen === custom && !answer.value.trim());
        for (const radio of radios) radio.parentElement?.classList.toggle("selected", radio.checked);
      };
      group.addEventListener("change", check);
      answer.addEventListener("input", () => { custom.checked = true; check(); });
      answer.addEventListener("focus", () => { custom.checked = true; check(); });
      form.addEventListener("submit", async event => {
        event.preventDefault();
        check();
        if (submit.disabled || !allowed() || current.sending) return;
        const chosen = radios.find(r => r.checked);
        const body = {prompt_id: q.prompt_id};
        if (chosen === custom) body.text = answer.value.trim();
        else body.option_index = Number(chosen.value);
        current.sending = true;
        group.disabled = true;
        answer.disabled = true;
        submit.disabled = true;
        feedback.textContent = tr("Sending answer…", "Отправляем ответ…");
        try {
          await api(path(q) + "/questions/" + encodeURIComponent(q.request_id), {method: "POST", body});
          if (current?.key === key) finish(q);
        } catch (error) {
          if (!allowed()) return;
          // Never resend an answer automatically. A failed POST may have
          // delivered before its response was lost. Read current server state.
          if (error?.status === 404) { finish(q); return; }
          try {
            const detail = await api(path(q));
            if (!allowed()) return;
            if (!matching(detail, q)) { finish(q); return; }
            current.sending = false;
            group.disabled = false;
            answer.disabled = false;
            feedback.textContent = tr("Answer not confirmed. You can try again.", "Ответ не подтверждён. Можно повторить отправку.");
            check();
          } catch (_) {
            if (!allowed()) return;
            feedback.textContent = tr("Delivery unknown. Reconnect before trying again.", "Доставка неизвестна. Переподключитесь перед повтором.");
          }
        }
      });
      check();
      if (typeof scroll === "function") scroll();
    }
    async function request(q, target) {
      if (!valid(q) || !live(q) || !target) return;
      if (current?.key === keyOf(q) && current.form.isConnected) return;
      const generation = ++sequence;
      try {
        // An SSE replay may contain a question already answered elsewhere;
        // never enable controls until the authenticated current run says it
        // is still pending. Mount the authoritative server snapshot.
        const detail = await api(path(q));
        if (generation !== sequence || !live(q) || !target.isConnected) return;
        if (matching(detail, q)) mount(detail.running.pending_question, target);
        else rememberClosed(q);
      } catch (_) {
        // A reconnect or a fresh snapshot can recover the card. Do not mount
        // from stale replay when the session cannot currently be verified.
      }
    }
    function handle(type, data, sessionId, promptId, target) {
      if (!data || data.session_id !== sessionId || data.prompt_id !== promptId) return false;
      if (type === "question_request") {
        request(data, target);
        return true;
      }
      if (type === "question_resolved") {
        if (typeof data.request_id === "string") finish(data);
        return true;
      }
      return false;
    }
    function restore(detail, target) {
      const q = detail?.running?.pending_question;
      if (q && valid(q)) return request(q, target);
      clear();
    }
    return Object.freeze({handle, restore, clear});
  }

  root.AccordQuestion = Object.freeze({create});
})(globalThis);
