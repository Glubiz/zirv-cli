"use strict";
// The zirv web UI. Everything shown is set through textContent, never as markup; there is no
// inline script or handler. The access key lives in sessionStorage only and travels as an
// Authorization header; the event streams cannot set one, so they pass it as ?k=.
(function () {
  var KEY_STORE = "zirv-key";
  var main = document.getElementById("main");
  var connEl = document.getElementById("conn");
  var liveEl = document.getElementById("live");
  var needsEl = document.getElementById("needs-badge");
  var addrEl = document.getElementById("addr");
  var overview = null;
  var filterRepo = "";
  var filterText = "";
  var events = null;
  var screenSource = null;
  var chatTimer = null;
  var retryTimer = null;
  var chatCache = null;
  var MAX_MESSAGE = 4096;
  // Refreshes the open session page's approval card; null off a session page.
  var sessionUpdate = null;
  var intakeEl = null;
  var intakeId = null;
  var intakeDone = null;
  var intakeReturn = null;
  // What the overview forms hold, so a re-render keeps what was typed.
  var formState = { open: false, repo: "", agent: "", task: "", seat: "", wAgent: "", prompt: "" };

  addrEl.textContent = location.host;

  function getKey() { return sessionStorage.getItem(KEY_STORE) || ""; }
  function setKey(k) { sessionStorage.setItem(KEY_STORE, k); }
  function clearKey() { sessionStorage.removeItem(KEY_STORE); }

  function h(tag, attrs) {
    var el = document.createElement(tag);
    var a = attrs || {};
    Object.keys(a).forEach(function (name) {
      if (name === "class") { el.className = a[name]; }
      else if (name === "text") { el.textContent = a[name]; }
      else if (a[name] === true) { el.setAttribute(name, ""); }
      else if (a[name] !== false && a[name] != null) { el.setAttribute(name, a[name]); }
    });
    for (var i = 2; i < arguments.length; i++) {
      var child = arguments[i];
      if (child == null) { continue; }
      el.appendChild(typeof child === "string" ? document.createTextNode(child) : child);
    }
    return el;
  }

  function show() {
    main.textContent = "";
    for (var i = 0; i < arguments.length; i++) { main.appendChild(arguments[i]); }
  }

  function announce(text) { liveEl.textContent = text; }

  function stopStreams() {
    if (events) { events.close(); events = null; }
    if (screenSource) { screenSource.close(); screenSource = null; }
    if (chatTimer) { clearInterval(chatTimer); chatTimer = null; }
    if (retryTimer) { clearTimeout(retryTimer); retryTimer = null; }
  }

  function api(path) {
    return fetch(path, { headers: { Authorization: "Bearer " + getKey() }, cache: "no-store" }).then(function (res) {
      if (res.status === 401) { var e = new Error("key"); e.code = 401; throw e; }
      if (res.status === 429) { var t = new Error("throttled"); t.code = 429; throw t; }
      if (!res.ok) { var f = new Error("http " + res.status); f.code = res.status; throw f; }
      return res.json();
    });
  }

  // ---- control: every write is one POST with the key and JSON ---------------------------
  function postJson(path, payload) {
    return fetch(path, {
      method: "POST",
      headers: { Authorization: "Bearer " + getKey(), "Content-Type": "application/json" },
      body: JSON.stringify(payload || {}),
      cache: "no-store"
    }).then(function (res) {
      return res.json().catch(function () { return {}; }).then(function (data) { return { code: res.status, data: data || {} }; });
    });
  }

  function setStatus(el, kind, text) { el.className = "status " + kind; el.textContent = text; }

  // Shows what a POST came back with: done, still pending (202), refused, or a bad key.
  function report(el, res, okText) {
    var data = res.data || {};
    if (res.code === 200) { setStatus(el, "ok", data.message || okText); return "done"; }
    // 202 is not success: the dashboard has not run it yet, so nothing is cleared or closed.
    if (res.code === 202 && data.status === "accepted") { setStatus(el, "ok", data.message || okText); return "done"; }
    if (res.code === 202) {
      setStatus(el, "warn", data.status === "pending" ? "Pending: the host has not answered yet. Look at the session before sending again." : (data.message || okText));
      return "pending";
    }
    if (res.code === 401) { clearKey(); keyScreen("Enter the key again."); return "refused"; }
    setStatus(el, "bad", data.message || data.error || ("Refused (" + res.code + ")"));
    return res.code === 409 ? "conflict" : "refused";
  }

  // Posts, keeping the buttons off while it runs. Resolves "done" (200), "pending" (202),
  // "conflict" (409) or "refused".
  function act(path, payload, statusEl, buttons, okText) {
    // Disabling the clicked button drops focus to the body: keep it inside, on the status line.
    var held = buttons.indexOf(document.activeElement) >= 0;
    buttons.forEach(function (b) { b.disabled = true; });
    statusEl.setAttribute("tabindex", "-1");
    if (held) { statusEl.focus(); }
    setStatus(statusEl, "busy", "Sending");
    return postJson(path, payload).then(function (res) {
      return report(statusEl, res, okText);
    }).catch(function () {
      setStatus(statusEl, "bad", "Could not reach the server. It may have stopped; this page reconnects on its own.");
      return "refused";
    }).then(function (taken) {
      buttons.forEach(function (b) { b.disabled = false; });
      return taken;
    });
  }

  function byteLength(text) { return new TextEncoder().encode(text).length; }

  function typing() {
    var a = document.activeElement;
    return !!a && main.contains(a) && /^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName);
  }

  // ---- states -------------------------------------------------------------------------
  function keyScreen(message) {
    stopStreams();
    closeIntake();
    overview = null;
    setConn("", false);
    var input = h("input", { id: "key", type: "text", autocomplete: "off", autocapitalize: "characters", spellcheck: "false", placeholder: "ABCDE-FGHJK-MNPQR", "aria-describedby": "key-help" });
    var err = h("p", { class: "err", role: "alert", text: message || "" });
    var form = h("form", { class: "keyform" },
      h("label", { for: "key", text: "Access key" }), input,
      h("p", { class: "muted", id: "key-help", text: "The key is shown by whatever hosts this page: the ^A U overlay of a zirv dashboard, or the status bar of a zirv terminal session. It is never put in a link." }),
      err,
      h("button", { class: "btn pri", type: "submit", text: "Open" }));
    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var typed = input.value.trim();
      if (!typed) { err.textContent = "Type the key the host shows."; return; }
      setKey(typed);
      start();
    });
    show(h("section", { class: "state-box", "aria-labelledby": "ktitle" }, h("h1", { id: "ktitle", text: "Enter the access key" }), form));
    input.focus();
  }

  function stateBox(title, body, bad) {
    show(h("section", { class: "state-box" + (bad ? " bad" : ""), role: bad ? "alert" : "status" }, h("h1", { text: title }), h("p", { class: "muted", text: body })));
  }

  function setConn(text, bad) {
    connEl.textContent = text;
    connEl.className = "conn" + (bad ? " bad" : "");
  }

  function serverStopped() {
    stopStreams();
    closeIntake();
    setConn("server stopped", true);
    stateBox("The web server stopped", "The host of this page closed. If another one takes over, this page reconnects and asks for the new key. Retrying every few seconds.", true);
    announce("The web server stopped");
    retryTimer = setTimeout(retry, 3000);
  }

  function retry() {
    api("/api/overview").then(function (doc) {
      overview = doc;
      route();
      openEvents();
    }).catch(function (e) {
      if (e.code === 401) { clearKey(); keyScreen("The host changed, enter its new key."); return; }
      retryTimer = setTimeout(retry, 3000);
    });
  }

  // ---- data ---------------------------------------------------------------------------
  function allSessions() {
    var rows = [];
    ((overview && overview.seats) || []).forEach(function (seat) {
      seat.panes.forEach(function (p) { rows.push({ s: p, repo: seat.name, own: true }); });
    });
    ((overview && overview.foreign) || []).forEach(function (f) {
      rows.push({ s: f, repo: baseName(f.repo), own: false });
    });
    return rows;
  }
  function baseName(path) { var parts = String(path || "").split(/[\\/]/).filter(Boolean); return parts.length ? parts[parts.length - 1] : "?"; }
  function stateOf(s) {
    if (s.attention && s.attention.state === "blocked") { return "blocked"; }
    if (s.state === "ended") { return "ended"; }
    if (s.attention) { return s.attention.state; }
    return s.state || "unknown";
  }
  function pillText(state) { return { blocked: "needs you", "done-unread": "done", working: "working", idle: "idle", ended: "ended", failed: "failed", unknown: "unknown" }[state] || state; }
  function age(ts) {
    if (!ts || !overview) { return ""; }
    var s = Math.max(0, overview.now - ts);
    if (s < 90) { return s + " s"; }
    if (s < 5400) { return Math.round(s / 60) + " min"; }
    return Math.round(s / 3600) + " h";
  }

  function updateBadge() {
    var n = overview && overview.needs_you ? overview.needs_you.length : 0;
    needsEl.hidden = n === 0;
    needsEl.textContent = "\u2691 " + n + " needs you";
  }

  // ---- overview -----------------------------------------------------------------------
  function card(row) {
    var s = row.s, st = stateOf(s);
    var title = s.title || s.agent || s.short;
    var link = h("a", { class: "card", href: "#/s/" + encodeURIComponent(s.short), "aria-label": title + ", " + pillText(st) });
    link.appendChild(h("div", { class: "card-head" },
      h("div", {}, h("div", { class: "title", text: title }), h("div", { class: "muted", text: row.repo + " \u00b7 " + (s.agent || "") + (s.role ? " \u00b7 " + s.role : "") })),
      h("span", { class: "pill " + st, text: pillText(st) })));
    if (s.workflow) {
      var steps = h("div", { class: "steps", "aria-hidden": "true" });
      for (var i = 1; i <= s.workflow.total; i++) { steps.appendChild(h("span", { class: "step" + (i <= s.workflow.index ? " on" : "") })); }
      link.appendChild(h("div", {}, steps, h("div", { class: "muted", text: s.workflow.kind + " \u00b7 step " + s.workflow.index + "/" + s.workflow.total + " \u00b7 " + s.workflow.step })));
    }
    var now = s.activity || (s.attention && s.attention.reason) || "";
    if (now) { link.appendChild(h("div", { class: "now" }, h("span", { class: "muted", text: "Now " }), now)); }
    var meta = h("div", { class: "meta" });
    meta.appendChild(h("span", { text: row.own ? "this dashboard" : "owner pid " + (s.owner_pid || s.pid || "?") }));
    if (s.started_at) { meta.appendChild(h("span", { text: age(s.started_at) })); }
    if (s.unread_mail) { meta.appendChild(h("span", { text: s.unread_mail + " unread mail" })); }
    link.appendChild(meta);
    return link;
  }

  function renderOverview() {
    updateBadge();
    var rows = allSessions();
    var repos = {};
    rows.forEach(function (r) { repos[r.repo] = (repos[r.repo] || 0) + 1; });
    var chips = h("div", { class: "chips", role: "group", "aria-label": "Filter by repo" });
    function chip(label, value) {
      var b = h("button", { class: "chip", type: "button", "aria-pressed": String(filterRepo === value), text: label });
      b.addEventListener("click", function () { filterRepo = value; renderOverview(); });
      chips.appendChild(b);
    }
    chip("All repos \u00b7 " + rows.length, "");
    Object.keys(repos).sort().forEach(function (r) { chip(r + " \u00b7 " + repos[r], r); });
    var filter = h("input", { class: "filter", type: "search", "aria-label": "Filter sessions", placeholder: "Filter by title or agent", value: filterText });
    filter.addEventListener("input", function () { filterText = filter.value; renderCards(); });
    chips.appendChild(filter);

    var wrap = h("div", { class: "cards" });
    function renderCards() {
      wrap.textContent = "";
      var q = filterText.toLowerCase();
      var shown = rows.filter(function (r) {
        if (filterRepo && r.repo !== filterRepo) { return false; }
        return !q || (String(r.s.title || "") + " " + String(r.s.agent || "")).toLowerCase().indexOf(q) >= 0;
      });
      if (!shown.length) {
        wrap.appendChild(h("p", { class: "muted", text: rows.length ? "No session matches the filter." : "No sessions yet. Start one in a zirv dashboard and it appears here." }));
      }
      shown.forEach(function (r) { wrap.appendChild(card(r)); });
    }
    renderCards();

    var parts = [h("div", {}, h("h1", { text: "Sessions" }), h("p", { class: "muted", text: rows.length + " sessions in " + Object.keys(repos).length + " repos \u00b7 every session on this machine" }))];
    var needs = (overview.needs_you || []);
    if (needs.length) {
      var box = h("section", { class: "needs", "aria-label": "Needs you" });
      needs.forEach(function (n) {
        box.appendChild(h("div", { class: "needs-row" }, h("strong", { text: "\u2691 " + (n.title || n.short) }), h("span", { text: n.reason || "" }),
          h("a", { href: "#/s/" + encodeURIComponent(n.short), text: "Open session" })));
      });
      box.appendChild(h("p", { class: "ro", text: "Open a session to answer it. Always-allow can only be given in the terminal." }));
      parts.push(box);
    }
    var approvals = overview.approvals || [];
    if (approvals.length) {
      var ap = h("section", { class: "needs", "aria-label": "Held approvals" });
      approvals.forEach(function (a) {
        ap.appendChild(h("div", { class: "needs-row" }, h("strong", { text: a.tool }), h("span", { class: "mono", text: a.preview }), h("span", { class: "muted", text: a.released ? "waiting in the pane" : "held by the dashboard" }),
          h("a", { href: "#/s/" + encodeURIComponent(a.short), text: "Open session" })));
      });
      parts.push(ap);
    }
    parts.push(openForms(), chips, wrap);
    show.apply(null, parts);
  }

  // ---- overview forms: a new repo (seat) and a new worker ------------------------------
  function field(id, labelText, control, help) {
    var kids = [h("label", { for: id, text: labelText }), control];
    if (help) { kids.push(h("span", { class: "muted", id: id + "-help", text: help })); control.setAttribute("aria-describedby", id + "-help"); }
    return h("div", { class: "field" }, kids[0], kids[1], kids[2] || null);
  }

  function openForms() {
    var seats = (overview && overview.seats) || [];
    var det = h("details", { class: "forms" });
    if (formState.open) { det.setAttribute("open", ""); }
    det.addEventListener("toggle", function () { formState.open = det.open; });
    det.appendChild(h("summary", { text: "Open a repo or start a worker" }));

    var repo = h("input", { id: "f-repo", type: "text", autocomplete: "off", spellcheck: "false", value: formState.repo, placeholder: "/path/to/repo" });
    var agent = h("input", { id: "f-agent", type: "text", autocomplete: "off", value: formState.agent, placeholder: "default" });
    var task = h("textarea", { id: "f-task", rows: "3" });
    task.value = formState.task;
    var seatStatus = h("p", { class: "status", role: "status", "aria-live": "polite" });
    var seatBtn = h("button", { class: "btn pri", type: "submit", text: "Open repo" });
    var seatForm = h("form", { class: "form", "aria-labelledby": "f-seat-h" },
      h("h2", { id: "f-seat-h", text: "New repo" }),
      field("f-repo", "Repo directory", repo, "An existing directory on this machine."),
      field("f-agent", "Agent (optional)", agent),
      field("f-task", "Task (optional)", task, "The seat asks you a question or two before it opens."),
      seatBtn, seatStatus);
    [[repo, "repo"], [agent, "agent"], [task, "task"]].forEach(function (p) { p[0].addEventListener("input", function () { formState[p[1]] = p[0].value; }); });
    seatForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      if (!repo.value.trim()) { setStatus(seatStatus, "bad", "Type the repo directory first."); return; }
      act("/api/seats", { repo: repo.value, agent: agent.value, task: task.value }, seatStatus, [seatBtn], "Opening").then(function (state) {
        if (state === "done") { formState.repo = ""; formState.agent = ""; formState.task = ""; repo.value = ""; agent.value = ""; task.value = ""; }
      });
    });

    var seat = h("select", { id: "w-seat" });
    seats.forEach(function (st) {
      var opt = h("option", { value: st.key, text: st.name + " (" + st.agent + ")" });
      if (st.key === formState.seat || (!formState.seat && st.active)) { opt.setAttribute("selected", ""); }
      seat.appendChild(opt);
    });
    var wAgent = h("input", { id: "w-agent", type: "text", autocomplete: "off", value: formState.wAgent, placeholder: "the seat's own agent" });
    var prompt = h("textarea", { id: "w-prompt", rows: "3" });
    prompt.value = formState.prompt;
    var workerStatus = h("p", { class: "status", role: "status", "aria-live": "polite" });
    var workerBtn = h("button", { class: "btn pri", type: "submit", text: "Start worker", disabled: !seats.length });
    var workerForm = h("form", { class: "form", "aria-labelledby": "w-h" },
      h("h2", { id: "w-h", text: "New worker" }),
      field("w-seat", "In repo", seat),
      field("w-agent", "Agent (optional)", wAgent),
      field("w-prompt", "What should it do?", prompt),
      workerBtn, workerStatus);
    seat.addEventListener("change", function () { formState.seat = seat.value; });
    wAgent.addEventListener("input", function () { formState.wAgent = wAgent.value; });
    prompt.addEventListener("input", function () { formState.prompt = prompt.value; });
    workerForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      if (!prompt.value.trim()) { setStatus(workerStatus, "bad", "Say what the worker should do."); return; }
      act("/api/seats/" + encodeURIComponent(seat.value) + "/workers", { agent: wAgent.value, prompt: prompt.value }, workerStatus, [workerBtn], "Started").then(function (state) {
        if (state === "done") { formState.prompt = ""; prompt.value = ""; }
      });
    });
    det.appendChild(h("div", { class: "form-row" }, seatForm, workerForm));
    return det;
  }

  // ---- the seat-intake question, asked here and in the dashboard -------------------------
  function closeIntake() {
    if (intakeEl) {
      intakeEl.remove();
      intakeEl = null;
      if (intakeReturn && document.body.contains(intakeReturn)) { intakeReturn.focus(); }
      intakeReturn = null;
    }
    // The overview may still list a question for a moment after it was answered: never reopen it.
    if (intakeId !== null) { intakeDone = intakeId; }
    intakeId = null;
  }

  function renderIntake(q) {
    if (!q) { closeIntake(); return; }
    if (intakeId === q.id || intakeDone === q.id) { return; }
    closeIntake();
    intakeId = q.id;
    var status = h("p", { class: "status", role: "status", "aria-live": "polite" });
    var body = h("div", { class: "dialog-body" });
    q.lines.forEach(function (line) { body.appendChild(h("p", { text: line })); });
    var buttons = [];
    function answer(payload, okText) {
      act("/api/intake/" + encodeURIComponent(String(q.id)), { answer: payload }, status, buttons, okText).then(function (state) {
        // 200: answered. 409: the dashboard (or another tab) answered first, so it is gone either
        // way. 202 stays open, marked pending, and a refusal leaves it up to try again.
        if (state === "done" || state === "conflict") { closeIntake(); }
      });
    }
    var cancel = h("button", { class: "btn", type: "button", text: "Cancel the seat" });
    cancel.addEventListener("click", function () { answer({ action: "cancel" }, "Cancelled"); });
    var first = null;
    var form;
    if (q.kind === "clarify") {
      var text = h("textarea", { id: "intake-text", rows: "3" });
      first = text;
      var send = h("button", { class: "btn pri", type: "submit", text: "Answer" });
      var skip = h("button", { class: "btn", type: "button", text: "Skip and plan anyway" });
      skip.addEventListener("click", function () { answer({ action: "skip" }, "Skipped"); });
      buttons = [send, skip, cancel];
      form = h("form", { class: "form" }, field("intake-text", "Your answer", text), h("div", { class: "ctl-row" }, send, skip, cancel), status);
      form.addEventListener("submit", function (ev) {
        ev.preventDefault();
        if (!text.value) { setStatus(status, "bad", "Type an answer, or skip."); return; }
        answer({ action: "text", text: text.value }, "Answered");
      });
    } else {
      var group = h("fieldset", { class: "choices" }, h("legend", { text: "Choose one" }));
      var picked = 0;
      var modelPick = h("select", { id: "intake-model", "aria-label": "Model" });
      q.models.forEach(function (name, i) { modelPick.appendChild(h("option", { value: String(i), text: name })); });
      var modelField = field("intake-model", "Model", modelPick);
      modelField.hidden = true;
      q.choices.forEach(function (label, i) {
        var id = "intake-c" + i;
        var radio = h("input", { type: "radio", name: "intake-choice", id: id, value: String(i) });
        if (i === 0) { radio.setAttribute("checked", ""); first = radio; }
        radio.addEventListener("change", function () { picked = i; modelField.hidden = q.model_at !== i; });
        group.appendChild(h("div", { class: "choice" }, radio, h("label", { for: id, text: label })));
      });
      var go = h("button", { class: "btn pri", type: "submit", text: "Confirm" });
      buttons = [go, cancel];
      form = h("form", { class: "form" }, group, modelField, h("div", { class: "ctl-row" }, go, cancel), status);
      form.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var payload = { action: "choose", index: picked };
        if (q.model_at === picked) { payload.model = Number(modelPick.value); }
        answer(payload, "Chosen");
      });
    }
    intakeReturn = document.activeElement;
    intakeEl = h("section", { class: "dialog", role: "dialog", "aria-modal": "true", "aria-labelledby": "intake-h", "aria-describedby": "intake-d" },
      h("h2", { id: "intake-h", text: q.title }), h("div", { id: "intake-d" }, body), form,
      h("p", { class: "muted", text: "The dashboard shows the same question; whichever answer arrives first is used." }));
    intakeEl.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") { ev.preventDefault(); cancel.click(); return; }
      if (ev.key !== "Tab") { return; }
      // Keep focus inside the dialog.
      var items = Array.prototype.filter.call(intakeEl.querySelectorAll("button, input, select, textarea"), function (el) { return !el.disabled && !el.hidden && !el.closest("[hidden]"); });
      if (!items.length) { return; }
      var firstItem = items[0], lastItem = items[items.length - 1];
      if (ev.shiftKey && document.activeElement === firstItem) { ev.preventDefault(); lastItem.focus(); }
      else if (!ev.shiftKey && document.activeElement === lastItem) { ev.preventDefault(); firstItem.focus(); }
      else if (items.indexOf(document.activeElement) < 0) { ev.preventDefault(); firstItem.focus(); }
    });
    document.body.appendChild(intakeEl);
    if (first) { first.focus(); }
    announce("The dashboard is asking a question about a new seat");
  }

  // ---- one session --------------------------------------------------------------------
  function findSession(short) {
    var rows = allSessions();
    for (var i = 0; i < rows.length; i++) { if (rows[i].s.short === short) { return rows[i]; } }
    return null;
  }

  function colourCss(c) {
    if (c === null || c === undefined) { return ""; }
    if (typeof c === "string") { return "#" + c; }
    var base = ["#000000", "#cd3131", "#0dbc79", "#e5e510", "#2472c8", "#bc3fbc", "#11a8cd", "#e5e5e5", "#666666", "#f14c4c", "#23d18b", "#f5f543", "#3b8eea", "#d670d6", "#29b8db", "#ffffff"];
    if (c < 16) { return base[c]; }
    if (c >= 232) { var g = 8 + (c - 232) * 10; return "rgb(" + g + "," + g + "," + g + ")"; }
    var n = c - 16, r = Math.floor(n / 36), gg = Math.floor(n / 6) % 6, b = n % 6;
    function lvl(x) { return x === 0 ? 0 : 55 + x * 40; }
    return "rgb(" + lvl(r) + "," + lvl(gg) + "," + lvl(b) + ")";
  }

  function drawScreen(pre, frame) {
    pre.textContent = "";
    frame.lines.forEach(function (runs, row) {
      runs.forEach(function (run) {
        var span = document.createElement("span");
        span.textContent = run[0];
        var flags = run[3], fg = colourCss(run[1]), bg = colourCss(run[2]);
        if (flags & 16) { var t = fg; fg = bg || "var(--term-bg)"; bg = t || "var(--term-fg)"; }
        if (fg) { span.style.color = fg; }
        if (bg) { span.style.backgroundColor = bg; }
        if (flags & 1) { span.style.fontWeight = "700"; }
        if (flags & 2) { span.style.opacity = "0.7"; }
        if (flags & 4) { span.style.fontStyle = "italic"; }
        if (flags & 8) { span.style.textDecoration = "underline"; }
        pre.appendChild(span);
      });
      pre.appendChild(document.createTextNode("\n"));
    });
  }

  function renderChat(box, doc, older) {
    var list = h("div", { class: "chat" });
    if (doc.older !== null && doc.older !== undefined) {
      var more = h("button", { class: "btn", type: "button", text: "Load earlier messages" });
      more.addEventListener("click", function () {
        api("/api/session/" + encodeURIComponent(doc.short) + "/chat?before=" + doc.older).then(function (prev) {
          chatCache = { short: doc.short, items: prev.items.concat(chatCache.items), older: prev.older };
          renderChat(box, { short: doc.short, items: chatCache.items, older: chatCache.older });
        }).catch(function () { announce("Could not load earlier messages"); });
      });
      list.appendChild(more);
    }
    if (!doc.items.length) { list.appendChild(h("p", { class: "muted", text: "No messages yet." })); }
    var names = { user: "asked", assistant: "says", tool: "tool", result: "result" };
    doc.items.forEach(function (it) {
      list.appendChild(h("div", { class: "msg " + it.role }, h("span", { class: "who", text: names[it.role] || it.role }), it.text));
    });
    box.textContent = "";
    box.appendChild(list);
  }

  function loadChat(box, short) {
    api("/api/session/" + encodeURIComponent(short) + "/chat").then(function (doc) {
      if (chatCache && chatCache.short === short && chatCache.items.length > doc.items.length) {
        // Earlier pages are loaded: keep them and replace only the newest window.
        doc.items = chatCache.items.slice(0, chatCache.items.length - Math.min(chatCache.items.length, doc.items.length)).concat(doc.items);
        doc.older = chatCache.older;
      }
      chatCache = { short: short, items: doc.items, older: doc.older };
      renderChat(box, doc);
    }).catch(function (e) {
      if (e.code === 401) { clearKey(); keyScreen("Enter the key again."); return; }
      box.textContent = "";
      box.appendChild(h("p", { class: "muted", text: e.code === 404 ? "This session has no readable transcript." : "Could not read the transcript." }));
    });
  }

  // ---- one session: message, interrupt, stop and the approval card -----------------------
  function approvalCard(a, own, short) {
    var status = h("p", { class: "status", role: "status", "aria-live": "polite" });
    var card = h("section", { class: "approval", "aria-label": "Approval needed" });
    card.appendChild(h("h2", { text: "Waiting for your answer: " + a.tool }));
    if (a.outside_sandbox) { card.appendChild(h("p", { class: "status warn", text: "This call runs outside the sandbox." })); }
    if (a.reason) { card.appendChild(h("p", { text: a.reason })); }
    card.appendChild(h("pre", { class: "cmd mono", tabindex: "0", "aria-label": "Full request", text: a.command || a.preview }));
    if (a.cwd) { card.appendChild(h("p", { class: "muted", text: "in " + a.cwd })); }
    var blocked = null;
    if (!own) { blocked = "Owned by another dashboard: answer it there."; }
    else if (a.released) { blocked = "This request is waiting in its pane. Answer it there (^A g goes to it)."; }
    var allow = h("button", { class: "btn pri", type: "button", text: "Allow once" });
    var deny = h("button", { class: "btn", type: "button", text: "Deny" });
    if (blocked) { allow.disabled = true; deny.disabled = true; }
    else if (!a.complete) {
      allow.disabled = true;
      blocked = "This request can't be shown in full (long, multi-line, masked or invisible characters), so it can't be allowed here: answer in the pane. You can still deny it.";
    }
    function decide(decision, okText) {
      act("/api/session/" + encodeURIComponent(short) + "/approve", { conn: a.conn, decision: decision, digest: a.digest }, status, [allow, deny], okText);
    }
    allow.addEventListener("click", function () { decide("allow_once", "Allowed once"); });
    deny.addEventListener("click", function () { decide("deny", "Denied"); });
    card.appendChild(h("div", { class: "ctl-row" }, allow, deny));
    if (blocked) { card.appendChild(h("p", { class: "ro", text: blocked })); }
    card.appendChild(h("p", { class: "ro", text: "Always-allow can only be given in the terminal." }));
    card.appendChild(status);
    return card;
  }

  function buildControls(row) {
    // "own" here means this page may type into it: this dashboard's pane, or another dashboard's
    // that granted this host class-A control (control === "a"); stop and mail work either way.
    // The grant comes and goes, so applyOwn() re-reads it on every overview.
    var s = row.s, short = s.short, own = null;
    var base = "/api/session/" + encodeURIComponent(short);
    var wrap = h("section", { class: "controls", "aria-label": "Control this session" });
    var approvals = h("div", { class: "approvals" });
    var shown = "";
    function update() {
      var current = findSession(short);
      // A session that left the overview keeps the last answer.
      var now = current ? current.own || current.s.control === "a" : own;
      if (now !== own) { own = now; applyOwn(); }
      var mine = ((overview && overview.approvals) || []).filter(function (a) { return a.short === short; });
      var sig = mine.map(function (a) { return [a.conn, a.digest, a.released, a.complete].join(":"); }).join("|") + (own ? "o" : "f");
      if (sig === shown) { return; }
      shown = sig;
      approvals.textContent = "";
      mine.forEach(function (a) { approvals.appendChild(approvalCard(a, own, short)); });
    }
    var msg = h("textarea", { id: "msg", rows: "3", "aria-describedby": "msg-help msg-count" });
    var count = h("span", { id: "msg-count", class: "muted", text: "0 / " + MAX_MESSAGE + " bytes" });
    var help = h("span", { id: "msg-help", class: "muted" });
    var sendBtn = h("button", { class: "btn pri", type: "submit" });
    var label = h("label", { for: "msg" });
    var msgStatus = h("p", { class: "status", role: "status", "aria-live": "polite" });
    var form = h("form", { class: "compose" },
      label, msg,
      h("div", { class: "ctl-row" }, sendBtn, count), help, msgStatus);
    function size() {
      var n = byteLength(msg.value);
      count.textContent = n + " / " + MAX_MESSAGE + " bytes";
      count.className = n > MAX_MESSAGE ? "bad-text" : "muted";
      sendBtn.disabled = n > MAX_MESSAGE;
      return n;
    }
    msg.addEventListener("input", size);
    function submit() {
      if (!msg.value.trim()) { setStatus(msgStatus, "bad", "Type a message first."); return; }
      if (size() > MAX_MESSAGE) { return; }
      act(base + "/send", { text: msg.value }, msgStatus, [sendBtn], "Sent").then(function (state) {
        if (state === "done") { msg.value = ""; size(); }
      });
    }
    msg.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) { ev.preventDefault(); submit(); }
    });
    form.addEventListener("submit", function (ev) { ev.preventDefault(); submit(); });

    var actStatus = h("p", { class: "status", role: "status", "aria-live": "polite" });
    var interrupt = h("button", { class: "btn", type: "button", text: "Interrupt" });
    var stop = h("button", { class: "btn danger", type: "button", text: "Stop" });
    var confirmRow = h("div", { class: "ctl-row", hidden: true });
    var reason = h("p", { class: "ro" });
    function applyOwn() {
      help.textContent = own ? "Enter sends, Shift+Enter adds a line (line breaks go as spaces)." : "Enter sends. This session is not in this dashboard, so the message is left as mail for it and never typed in.";
      sendBtn.textContent = own ? "Send" : "Send as mail";
      label.textContent = own ? "Message to this session" : "Mail to this session";
      interrupt.disabled = !own;
      reason.textContent = own ? "" : "Read-only except stop and mail: this session belongs to another process (pid " + (s.owner_pid || s.pid || "?") + ").";
    }
    // act() re-enables every button it was given, so Interrupt is put back afterwards.
    interrupt.addEventListener("click", function () { act(base + "/interrupt", {}, actStatus, [interrupt, stop], "Interrupted").then(applyOwn); });
    var yes = h("button", { class: "btn danger", type: "button", text: "Stop this session" });
    var no = h("button", { class: "btn", type: "button", text: "Keep it running" });
    confirmRow.appendChild(h("span", { text: "Stop this session? Its work in progress is lost." }));
    confirmRow.appendChild(yes);
    confirmRow.appendChild(no);
    stop.addEventListener("click", function () { confirmRow.hidden = false; stop.setAttribute("aria-expanded", "true"); yes.focus(); });
    no.addEventListener("click", function () { confirmRow.hidden = true; stop.setAttribute("aria-expanded", "false"); stop.focus(); });
    yes.addEventListener("click", function () {
      confirmRow.hidden = true;
      act(base + "/stop", {}, actStatus, [interrupt, stop, yes], "Stop requested").then(applyOwn);
    });
    stop.setAttribute("aria-expanded", "false");
    wrap.appendChild(approvals);
    wrap.appendChild(form);
    wrap.appendChild(h("div", { class: "ctl-row" }, interrupt, stop));
    wrap.appendChild(confirmRow);
    wrap.appendChild(reason);
    wrap.appendChild(actStatus);
    update();
    return { el: wrap, update: update };
  }

  function renderSession(short) {
    var row = findSession(short);
    if (!row) {
      show(h("a", { href: "#/", text: "\u2190 All sessions" }), h("section", { class: "state-box" }, h("h1", { text: "Session not found" }), h("p", { class: "muted", text: "It may have ended and left the registry." })));
      return;
    }
    var s = row.s, st = stateOf(s);
    var body = h("div", { class: "chat-box", "aria-live": "off" }, h("p", { class: "muted", text: "Loading" }));
    var tabs = h("div", { class: "tabs", role: "tablist", "aria-label": "View" });
    var chatTab = h("button", { class: "tab", type: "button", role: "tab", "aria-selected": "true", text: "Chat" });
    var screenTab = h("button", { class: "tab", type: "button", role: "tab", "aria-selected": "false", text: "Live screen", disabled: !s.screen });
    tabs.appendChild(chatTab);
    tabs.appendChild(screenTab);

    function showChat() {
      chatTab.setAttribute("aria-selected", "true"); screenTab.setAttribute("aria-selected", "false");
      if (screenSource) { screenSource.close(); screenSource = null; }
      body.textContent = "";
      loadChat(body, short);
      if (chatTimer) { clearInterval(chatTimer); }
      chatTimer = setInterval(function () { loadChat(body, short); }, 4000);
    }
    function showScreen() {
      chatTab.setAttribute("aria-selected", "false"); screenTab.setAttribute("aria-selected", "true");
      // Each open stream holds a slot here and on the owner until a later write fails, so keep this one.
      if (screenSource && screenSource.short === short && screenSource.readyState !== EventSource.CLOSED) { return; }
      if (screenSource) { screenSource.close(); screenSource = null; }
      if (chatTimer) { clearInterval(chatTimer); chatTimer = null; }
      var pre = h("pre", { class: "screen", "aria-label": "Live terminal screen", tabindex: "0" });
      body.textContent = "";
      body.appendChild(h("p", { class: "ro", text: "Live view only. Use the message box above, or type in the dashboard terminal." }));
      body.appendChild(pre);
      pre.textContent = "Waiting for output";
      var src = new EventSource("/api/session/" + encodeURIComponent(short) + "/screen?k=" + encodeURIComponent(getKey()));
      src.short = short;
      screenSource = src;
      var unavailable = "The live screen is not available right now. Open this tab again to retry.";
      // An event still queued from a replaced source must not touch this one.
      screenSource.addEventListener("screen", function (ev) { if (src !== screenSource) { return; } try { drawScreen(pre, JSON.parse(ev.data)); } catch (e) { /* a bad frame is skipped */ } });
      screenSource.addEventListener("ended", function () { if (src !== screenSource) { return; } pre.textContent = "This pane ended."; src.close(); });
      screenSource.addEventListener("stopped", function () { if (src !== screenSource) { return; } pre.textContent = "The web server stopped."; src.close(); });
      screenSource.addEventListener("unavailable", function (ev) {
        if (src !== screenSource) { return; }
        var text = unavailable;
        try { if (JSON.parse(ev.data).reason === "too_large") { text = "This screen is too large to show remotely."; } } catch (e) { /* keep the general text */ }
        pre.textContent = text;
        src.close();
      });
      // A refused open (no retry) closes the source; a dropped connection reconnects by itself.
      screenSource.onerror = function () { if (src !== screenSource) { return; } if (src.readyState === EventSource.CLOSED) { pre.textContent = unavailable; } };
    }
    chatTab.addEventListener("click", showChat);
    screenTab.addEventListener("click", showScreen);

    var side = h("aside", { class: "side-col", "aria-label": "Details" }, h("h2", { text: "Details" }));
    var dl = h("dl", {});
    function add(k, v) { if (v === null || v === undefined || v === "") { return; } dl.appendChild(h("dt", { text: k })); dl.appendChild(h("dd", { text: String(v) })); }
    add("Repo", row.repo); add("Agent", s.agent); add("Role", s.role); add("Id", s.short);
    add("Owner", row.own ? "this dashboard (pid " + overview.host_pid + ")" : "pid " + (s.owner_pid || s.pid || "?"));
    if (s.workflow) { add("Workflow", s.workflow.kind + " \u00b7 " + s.workflow.step + " (" + s.workflow.index + "/" + s.workflow.total + ")"); }
    add("Parent", s.parent); add("Unread mail", s.unread_mail); add("Rot score", s.rot);
    if (s.started_at) { add("Running", age(s.started_at)); }
    side.appendChild(dl);

    var controls = buildControls(row);
    sessionUpdate = function () {
      controls.update();
      // Another dashboard's screen comes and goes with its grant, like its control.
      if (screenTab.getAttribute("aria-selected") !== "true") {
        var current = findSession(short);
        screenTab.disabled = !(current && current.s.screen);
      }
    };
    show(h("a", { href: "#/", text: "\u2190 All sessions" }),
      h("div", {}, h("h1", { text: s.title || s.agent || s.short }), h("p", { class: "muted" }, h("span", { class: "pill " + st, text: pillText(st) }), " ", (s.activity || (s.attention && s.attention.reason) || ""))),
      h("div", { class: "layout" }, h("div", { class: "main-col" }, controls.el, tabs, body), side));
    chatCache = null;
    showChat();
  }

  // ---- routing and streams ------------------------------------------------------------
  function route() {
    if (!overview) { return; }
    var m = /^#\/s\/([A-Za-z0-9]+)$/.exec(location.hash);
    if (screenSource) { screenSource.close(); screenSource = null; }
    if (chatTimer) { clearInterval(chatTimer); chatTimer = null; }
    sessionUpdate = null;
    renderIntake(overview.intake);
    if (m) { renderSession(m[1]); } else { renderOverview(); }
    main.focus({ preventScroll: true });
  }

  function onOverview(doc) {
    var wasSession = /^#\/s\//.test(location.hash);
    overview = doc;
    updateBadge();
    renderIntake(doc.intake);
    if (wasSession) {
      if (sessionUpdate) { sessionUpdate(); }
    } else if (!typing()) {
      renderOverview();
    }
  }

  function openEvents() {
    if (events) { events.close(); }
    events = new EventSource("/api/events?k=" + encodeURIComponent(getKey()));
    events.addEventListener("overview", function (ev) {
      try { onOverview(JSON.parse(ev.data)); setConn("live", false); } catch (e) { /* ignore a bad document */ }
    });
    events.addEventListener("stopped", serverStopped);
    events.onerror = function () {
      setConn("reconnecting", true);
      if (events && events.readyState === EventSource.CLOSED) { serverStopped(); }
    };
  }

  function start() {
    stopStreams();
    if (!getKey()) { keyScreen(""); return; }
    stateBox("Loading", "Reading sessions", false);
    api("/api/overview").then(function (doc) {
      overview = doc;
      setConn("live", false);
      route();
      openEvents();
    }).catch(function (e) {
      if (e.code === 401) { clearKey(); keyScreen("That key was not accepted. Check it against the one the host shows."); return; }
      if (e.code === 429) { clearKey(); keyScreen("Too many wrong keys. Wait a minute and try again."); return; }
      if (e.code === 503) { stateBox("Starting", "The host is still collecting sessions. Retrying.", false); retryTimer = setTimeout(start, 1500); return; }
      serverStopped();
    });
  }

  window.addEventListener("hashchange", route);
  start();
})();
