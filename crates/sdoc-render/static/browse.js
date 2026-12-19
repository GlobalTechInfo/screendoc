/* ScreenDoc session browser: list, filter, search, detail, actions.
 * Keyboard: ↑/↓ move, Enter open, / search, p player, Esc close. */
"use strict";

const $ = (id) => document.getElementById(id);
const PAGE_SIZE = 50;
let page = 1;
let selected = -1; // index into the current page's rows
let rows = [];     // current page's summaries
let detailId = null;

const state = { q: "", status: "", mode: "", encrypted: "", sort: "newest" };

function esc(s) {
  const d = document.createElement("i");
  d.textContent = s == null ? "" : String(s);
  return d.innerHTML;
}

function fmtTime(ms) {
  if (!ms) return "–";
  const d = new Date(ms);
  const today = new Date();
  const sameDay = d.toDateString() === today.toDateString();
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return sameDay ? "today " + time : d.toLocaleDateString() + " " + time;
}

function fmtDur(ms) {
  if (ms == null) return "–";
  const s = Math.round(ms / 1000);
  if (s < 60) return s + "s";
  const m = Math.floor(s / 60);
  return m + "m " + (s % 60) + "s";
}

function stateClass(st) {
  switch (st) {
    case "finalized": case "recording": return "ok";
    case "interrupted": case "corrupt": return "err";
    case "recovery-required": case "finalizing": return "warn";
    default: return "";
  }
}

async function load() {
  const p = new URLSearchParams({
    page: String(page), page_size: String(PAGE_SIZE), sort: state.sort,
  });
  if (state.q) p.set("q", state.q);
  if (state.status) p.set("status", state.status);
  if (state.mode) p.set("mode", state.mode);
  if (state.encrypted) p.set("encrypted", state.encrypted);
  const res = await fetch("/api/sessions?" + p.toString());
  if (!res.ok) { $("count").textContent = "list failed: " + res.status; return; }
  const data = await res.json();
  rows = data.items;
  selected = -1;
  renderRows();
  renderPager(data);
}

function renderRows() {
  const tb = $("rows");
  tb.innerHTML = "";
  rows.forEach((r, i) => {
    const tr = document.createElement("tr");
    tr.dataset.index = i;
    tr.tabIndex = 0;
    tr.setAttribute("role", "row");
    tr.setAttribute("aria-label", "session " + (r.title || r.id));
    const st = document.createElement("td");
    st.innerHTML = "<strong>" + esc(r.title || "(untitled)") + "</strong>" +
      '<span class="id">' + esc(r.id) + "</span>";
    const td2 = document.createElement("td");
    td2.textContent = fmtTime(r.started_unix_ms);
    const td3 = document.createElement("td");
    td3.textContent = fmtDur(r.duration_ms);
    const td4 = document.createElement("td");
    td4.textContent = r.mode;
    const td5 = document.createElement("td");
    const badge = document.createElement("span");
    badge.className = "badge " + stateClass(r.state);
    badge.textContent = r.state.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
    if (r.encrypted) {
      const enc = document.createElement("span");
      enc.className = "badge";
      enc.textContent = "enc";
      enc.title = "encrypted at rest";
      td5.append(badge, " ");
      td5.append(enc);
    } else {
      td5.append(badge);
    }
    tr.append(st, td2, td3, td4, td5);
    tr.addEventListener("click", () => selectAndOpen(i));
    tr.addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); selectAndOpen(i); }
    });
    tb.appendChild(tr);
  });
  if (rows.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = 5;
    td.className = "dim";
    td.textContent = "no sessions match";
    tr.appendChild(td);
    tb.appendChild(tr);
  }
}

function renderPager(data) {
  const maxPage = Math.max(1, data.total_pages);
  $("pageinfo").textContent = "page " + data.page + " of " + maxPage +
    " · " + data.total + " session" + (data.total === 1 ? "" : "s");
  $("prev").disabled = data.page <= 1;
  $("next").disabled = data.page >= maxPage;
  $("count").textContent = data.total + " session" + (data.total === 1 ? "" : "s") +
    (state.q ? ' matching “' + state.q + "”" : "");
}

function selectAndOpen(i) {
  selected = i;
  document.querySelectorAll("#rows tr").forEach((tr) =>
    tr.classList.toggle("sel", Number(tr.dataset.index) === i));
  const r = rows[i];
  if (r) openDetail(r.id);
}

async function openDetail(id) {
  detailId = id;
  const res = await fetch("/api/sessions/" + encodeURIComponent(id));
  const d = $("detail");
  if (!res.ok) {
    $("d-title").textContent = "detail failed: " + res.status;
    d.hidden = false;
    return;
  }
  const data = await res.json();
  const s = data.summary;
  $("d-title").textContent = s.title || s.id;
  const meta = $("d-meta");
  meta.innerHTML = "";
  const add = (k, v) => {
    if (v == null || v === "") return;
    const dt = document.createElement("dt");
    dt.textContent = k;
    const dd = document.createElement("dd");
    dd.textContent = v;
    meta.append(dt, dd);
  };
  add("id", s.id);
  add("started", fmtTime(s.started_unix_ms));
  add("duration", fmtDur(s.duration_ms));
  add("mode", s.mode);
  add("status", s.state);
  add("shell", s.shell);
  add("repo", s.git_repo);
  add("group", s.group);
  add("encrypted", s.encrypted ? "yes" : "no");

  const ch = $("d-chapters");
  ch.innerHTML = "";
  if (data.chapters.length === 0) {
    const li = document.createElement("li");
    li.className = "dim";
    li.textContent = "no chapters";
    ch.appendChild(li);
  }
  data.chapters.forEach((c) => {
    const li = document.createElement("li");
    li.textContent = c.title + " · " + Math.round(c.at_ms / 1000) + "s";
    ch.appendChild(li);
  });

  const cmd = $("d-commands");
  cmd.innerHTML = "";
  if (data.commands_preview.length === 0) {
    const li = document.createElement("li");
    li.className = "dim";
    li.textContent = "no command previews";
    cmd.appendChild(li);
  }
  data.commands_preview.forEach((c) => {
    const li = document.createElement("li");
    li.textContent = c;
    cmd.appendChild(li);
  });

  const acts = $("d-actions");
  acts.innerHTML = "";
  const mk = (label, fn) => {
    const li = document.createElement("li");
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    b.addEventListener("click", fn);
    li.appendChild(b);
    acts.appendChild(li);
  };
  mk("▶ Open player", () => { window.open("/player/" + encodeURIComponent(id), "_self"); });
  mk("⧉ Copy play command", () => copyText("screendoc play " + s.id));
  mk("⧉ Copy share command", () => copyText("screendoc share " + s.id + " --secret --yes"));
  d.hidden = false;
  d.focus();
}

function copyText(t) {
  const done = () => { /* transient feedback */ };
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(t).then(done, done);
  }
}

// --- controls -----------------------------------------------------------
let deb = 0;
$("q").addEventListener("input", () => {
  clearTimeout(deb);
  deb = setTimeout(() => { state.q = $("q").value.trim(); page = 1; load(); }, 200);
});
[["status", "status"], ["mode", "mode"], ["encrypted", "encrypted"], ["sort", "sort"]]
  .forEach(([id, key]) => {
    $(id).addEventListener("change", () => {
      state[key] = $(id).value;
      page = 1;
      load();
    });
  });
$("prev").addEventListener("click", () => { if (page > 1) { page--; load(); } });
$("next").addEventListener("click", () => { page++; load(); });

document.addEventListener("keydown", (e) => {
  const typing = /INPUT|SELECT|TEXTAREA/.test(document.activeElement.tagName);
  if (e.key === "/" && !typing) {
    e.preventDefault();
    $("q").focus();
    return;
  }
  if (typing) return;
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    const delta = e.key === "ArrowDown" ? 1 : -1;
    let n = selected + delta;
    if (n < 0) n = rows.length - 1;
    if (n >= rows.length) n = 0;
    if (n >= 0) selectAndOpen(n);
  } else if (e.key === "Enter" && selected >= 0) {
    openDetail(rows[selected].id);
  } else if (e.key === "p" && detailId) {
    window.open("/player/" + encodeURIComponent(detailId), "_self");
  } else if (e.key === "Escape") {
    $("detail").hidden = true;
    detailId = null;
  }
});

load();
