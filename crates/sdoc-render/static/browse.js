/* ScreenDoc session browser: list, filter, search, detail, actions.
 * Keyboard: ↑/↓ move, Enter open, / search, p player, Esc close. */
"use strict";

const $ = (id) => document.getElementById(id);
const PAGE_SIZE = 50;
let page = 1;
let selected = -1; // index into the current page's rows
let rows = [];     // current page's summaries
let detailId = null;
let listGen = 0;   // a superseded list response must not touch the DOM
let detailGen = 0; // ...nor a superseded detail response

const state = { q: "", status: "", mode: "", encrypted: "", sort: "newest", tag: "", from: "", to: "" };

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
    case "recovery_required": case "finalizing": return "warn";
    default: return "";
  }
}

async function load() {
  const gen = ++listGen;
  const p = new URLSearchParams({
    page: String(page), page_size: String(PAGE_SIZE), sort: state.sort,
  });
  if (state.q) p.set("q", state.q);
  if (state.status) p.set("status", state.status);
  if (state.mode) p.set("mode", state.mode);
  if (state.encrypted) p.set("encrypted", state.encrypted);
  if (state.tag) p.set("tag", state.tag);
  if (state.from) p.set("from", state.from);
  if (state.to) p.set("to", state.to);
  let data;
  try {
    const res = await fetch("/api/sessions?" + p.toString());
    if (gen !== listGen) return; // a newer request won
    if (!res.ok) { $("count").textContent = "list failed: " + res.status; return; }
    data = await res.json();
  } catch (err) {
    if (gen === listGen) $("count").textContent = "list failed: " + err;
    return;
  }
  if (gen !== listGen) return;
  // The server clamps the page: follow it so paging cannot drift.
  page = data.page;
  rows = data.items;
  selected = -1;
  renderRows();
  renderPager(data);
}

function renderRows() {
  const tb = $("rows");
  tb.replaceChildren();
  rows.forEach((r, i) => {
    const tr = document.createElement("tr");
    tr.dataset.index = i;
    tr.tabIndex = 0;
    tr.setAttribute("role", "row");
    tr.setAttribute("aria-label", "session " + (r.title || r.id));
    const st = document.createElement("td");
    const strong = document.createElement("strong");
    strong.textContent = r.title || "(untitled)";
    const idSpan = document.createElement("span");
    idSpan.className = "id";
    idSpan.textContent = r.id;
    st.append(strong, idSpan);
    for (const t of r.tags || []) {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = t;
      st.append(tag);
    }
    if (r.tags_error) {
      const warn = document.createElement("span");
      warn.className = "tag";
      warn.textContent = "⚠ tags";
      warn.title = r.tags_error;
      st.append(warn);
    }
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
  const gen = ++detailGen;
  const d = $("detail");
  const clearDetail = () => {
    for (const el of ["d-meta", "d-chapters", "d-commands", "d-actions"]) $(el).replaceChildren();
  };
  let data;
  try {
    const res = await fetch("/api/sessions/" + encodeURIComponent(id));
    if (gen !== detailGen) return;
    if (!res.ok) throw new Error("HTTP " + res.status);
    data = await res.json();
  } catch (err) {
    if (gen !== detailGen) return;
    // Never leave the previous session's content under a failure heading.
    clearDetail();
    $("d-title").textContent = "detail failed: " + err.message;
    d.hidden = false;
    return;
  }
  if (gen !== detailGen) return;
  const s = data.summary;
  $("d-title").textContent = s.title || s.id;
  const meta = $("d-meta");
  meta.replaceChildren();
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
  add("tags", (s.tags || []).join(" "));
  add("group", s.group);
  add("encrypted", s.encrypted ? "yes" : "no");

  const ch = $("d-chapters");
  ch.replaceChildren();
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
  cmd.replaceChildren();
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
  acts.replaceChildren();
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
  mk("⧉ Copy play command", () => copyText("screendoc play " + shQuote(s.id)));
  mk("⧉ Copy share command", () => copyText("screendoc share " + shQuote(s.id) + " --secret --yes"));
  d.hidden = false;
  d.focus();
}

// POSIX single-quote: the rename command allows any character in an id.
function shQuote(s) {
  return "'" + String(s).replace(/'/g, "'\\''") + "'";
}

function copyText(t) {
  const feedback = (ok) => {
    const li = document.createElement("li");
    li.className = "copy-note";
    if (ok) {
      li.textContent = "copied";
      setTimeout(() => li.remove(), 1500);
    } else {
      // Automatic copying failed: offer the text itself, selected.
      const inp = document.createElement("input");
      inp.value = t;
      inp.readOnly = true;
      inp.className = "copy-fallback";
      inp.setAttribute("aria-label", "copy failed; select and copy this command");
      li.append("copy failed: ", inp);
      inp.focus();
      inp.select();
    }
    $("d-actions").appendChild(li);
  };
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(t).then(() => feedback(true), () => feedback(false));
  } else {
    feedback(false);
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
// Saved views (written by the CLI; this page only reads and applies them).
function applyView(v) {
  state.q = v.q || ""; $("q").value = state.q;
  state.status = v.status || ""; $("status").value = state.status;
  state.mode = v.mode || ""; $("mode").value = state.mode;
  state.encrypted = v.encrypted == null ? "" : String(v.encrypted);
  $("encrypted").value = state.encrypted;
  state.sort = v.oldest_first ? "oldest" : "newest"; $("sort").value = state.sort;
  state.tag = (v.tags || []).join(","); $("tag").value = state.tag;
  state.from = v.from_unix_ms == null ? "" : String(v.from_unix_ms);
  state.to = v.to_unix_ms == null ? "" : String(v.to_unix_ms);
  page = 1;
  load();
}
async function loadViews() {
  try {
    const res = await fetch("/api/views");
    if (!res.ok) return;
    const listed = await res.json();
    const views = listed.views || [];
    const problems = listed.problems || [];
    const sel = $("view");
    for (const v of views) {
      const o = document.createElement("option");
      o.value = v.name;
      o.textContent = v.name;
      sel.appendChild(o);
    }
    // A damaged view is visible, not just logged: it is not silently gone.
    for (const p of problems) {
      const o = document.createElement("option");
      o.disabled = true;
      o.textContent = "⚠ " + p.split(":")[0].replace(/\.json$/, "");
      o.title = p;
      sel.appendChild(o);
    }
    sel.addEventListener("change", () => {
      const v = views.find((x) => x.name === sel.value);
      // "none" clears what the view set instead of leaving it behind.
      applyView(v || {});
    });
    const wanted = new URLSearchParams(location.search).get("view");
    const v = wanted && views.find((x) => x.name === wanted);
    if (v) {
      sel.value = wanted;
      applyView(v);
    } else if (wanted && problems.some((p) => p.startsWith(wanted + ".json"))) {
      // Its filters were NOT applied: say so instead of showing the
      // ordinary listing as if the view had matched nothing.
      $("count").textContent = "view “" + wanted + "” could not be loaded (see the ⚠ entry)";
    }
  } catch (_) {
    // The views are optional: the plain filters keep working.
  }
}
loadViews();

let tagDeb = 0;
$("tag").addEventListener("input", () => {
  clearTimeout(tagDeb);
  tagDeb = setTimeout(() => { state.tag = $("tag").value.trim(); page = 1; load(); }, 200);
});
$("prev").addEventListener("click", () => { if (page > 1) { page--; load(); } });
$("next").addEventListener("click", () => { page++; load(); });

document.addEventListener("keydown", (e) => {
  if (e.defaultPrevented) return; // a row or the timeline already handled it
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
    // A focused button or link owns Enter (its own action must win).
    if (e.target.closest && e.target.closest("button, a")) return;
    openDetail(rows[selected].id);
  } else if (e.key === "p" && detailId) {
    window.open("/player/" + encodeURIComponent(detailId), "_self");
  } else if (e.key === "Escape") {
    $("detail").hidden = true;
    detailId = null;
    detailGen++; // an in-flight detail response is now stale
  }
});

load();
