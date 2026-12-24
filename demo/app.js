"use strict";
const $ = (id) => document.getElementById(id);
const css = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
const dollars = (v) => (v / 1e4).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const price = (p) => (p / 1e4).toFixed(2);
const clock = (ns) => {
  const s = ns / 1e9;
  const two = (v) => String(Math.floor(v)).padStart(2, "0");
  return `${two(s / 3600)}:${two((s / 60) % 60)}:${(s % 60).toFixed(3).padStart(6, "0")}`;
};
const el = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};

function replay(day) {
  const seek = $("seek");
  seek.max = day.frames.length - 1;
  let at = 0, timer = null;

  function level(side, [at_price, shares], mine, scale) {
    const row = el("li", side);
    const bar = el("div", "bar");
    const size = el("span");
    size.style.width = `${(100 * shares) / scale}%`;
    bar.append(size);
    let note = String(shares);
    for (const [, p, left, ahead] of mine) {
      if (p !== at_price) continue;
      const own = el("span", "mine");
      own.style.left = `${Math.min((100 * ahead) / scale, 98)}%`;
      own.style.width = `${(100 * left) / scale}%`;
      own.title = `our ${left} shares, ${ahead} ahead`;
      bar.append(own);
      note = `${ahead} ahead · ${shares}`;
    }
    row.append(el("b", "", price(at_price)), bar, el("em", "", note));
    return row;
  }

  function draw() {
    const [time, bids, asks, resting, position, cash, fills] = day.frames[at];
    const scale = Math.max(1, ...bids.map((l) => l[1]), ...asks.map((l) => l[1])) * 1.1;
    const rows = [...asks].reverse().map((l) => level("ask", l, resting.filter((r) => r[0] < 0), scale));
    rows.push(el("li", "gap"), ...bids.map((l) => level("bid", l, resting.filter((r) => r[0] > 0), scale)));
    $("ladder").replaceChildren(...rows);
    $("time").textContent = clock(time);
    $("position").textContent = `${position} sh`;
    const mid = bids.length && asks.length ? (bids[0][0] + asks[0][0]) / 2 : 0;
    $("value").textContent = mid || !position ? `$${dollars(cash + position * mid)}` : "–";
    $("count").textContent = fills;
    const latest = day.fills.slice(Math.max(0, fills - 8), fills).reverse();
    $("fills").replaceChildren(...latest.map(([t, , side, p, shares, passive]) =>
      el("li", "", `${side > 0 ? "bought" : "sold"} ${shares} at ${price(p)} · ${passive ? "resting" : "taking"} · ${clock(t)}`)));
    seek.value = at;
  }

  function stop() {
    clearInterval(timer);
    timer = null;
    $("play").textContent = "Play";
  }
  $("play").onclick = () => {
    if (timer) return stop();
    if (at >= day.frames.length - 1) at = 0;
    $("play").textContent = "Pause";
    timer = setInterval(() => {
      at = Math.min(at + Number($("speed").value), day.frames.length - 1);
      draw();
      if (at >= day.frames.length - 1) stop();
    }, 120);
  };
  $("next").onclick = () => {
    stop();
    const have = day.frames[at][6];
    const found = day.frames.findIndex((f, i) => i > at && f[6] > have);
    at = found < 0 ? day.frames.length - 1 : found;
    draw();
  };
  seek.oninput = () => {
    stop();
    at = Number(seek.value);
    draw();
  };
  // Start where the book has formed and orders are waiting.
  at = Math.max(0, day.frames.findIndex((f) => f[1].length >= 6 && f[2].length >= 6 && f[3].length >= 2));
  draw();
}

function plot(canvas, values, labels, bars) {
  const ratio = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, h = canvas.clientHeight;
  canvas.width = w * ratio;
  canvas.height = h * ratio;
  const g = canvas.getContext("2d");
  g.scale(ratio, ratio);
  const low = Math.min(0, ...values), high = Math.max(0, ...values);
  const pad = { left: 46, right: 6, top: 8, bottom: 20 };
  const y = (v) => pad.top + ((high - v) / (high - low || 1)) * (h - pad.top - pad.bottom);
  g.font = "12px system-ui, sans-serif";
  g.fillStyle = css("--soft");
  g.strokeStyle = css("--line");
  g.textAlign = "right";
  for (const v of new Set([low, 0, high])) {
    g.beginPath();
    g.moveTo(pad.left, y(v));
    g.lineTo(w - pad.right, y(v));
    g.stroke();
    g.fillText(v.toFixed(high - low < 0.5 ? 3 : 1), pad.left - 6, y(v) + 4);
  }
  const step = (w - pad.left - pad.right) / (bars ? values.length : Math.max(1, values.length - 1));
  if (bars) {
    g.textAlign = "center";
    values.forEach((v, i) => {
      g.fillStyle = css("--mine");
      g.fillRect(pad.left + step * (i + 0.2), Math.min(y(v), y(0)), step * 0.6, Math.abs(y(v) - y(0)));
      g.fillStyle = css("--soft");
      g.fillText(labels[i], pad.left + step * (i + 0.5), h - 4);
    });
  } else {
    g.strokeStyle = css("--mine");
    g.lineWidth = 2;
    g.beginPath();
    values.forEach((v, i) => g[i ? "lineTo" : "moveTo"](pad.left + step * i, y(v)));
    g.stroke();
    g.textAlign = "left";
    g.fillText(labels[0], pad.left, h - 4);
    g.textAlign = "right";
    g.fillText(labels[1], w - pad.right, h - 4);
  }
}

function formulas(set) {
  const box = $("formula");
  const key = (s) => s.replace(/\s+/g, "").toLowerCase();
  let shown = set.rows[0];
  $("panel-note").textContent =
    `${set.days} made-up days of ${set.names} instruments with a small five-day reversal planted in them, so the ` +
    `reversal formulas should look good here; on real data expect far less. The ${set.rows.length} formulas share ` +
    `work: ${set.written} operations written, ${set.computed} computed.`;
  $("known").replaceChildren(...set.rows.map((r) => new Option(r.name, r.formula)));
  const chips = set.rows.map((row) => {
    const button = el("button", "", row.name.replaceAll("_", " "));
    button.type = "button";
    button.onclick = () => {
      box.value = row.formula;
      show();
    };
    return button;
  });
  $("chips").replaceChildren(...chips);

  function charts() {
    plot($("curve"), shown.curve, ["day 1", `day ${set.days}`], false);
    plot($("decay"), Object.values(shown.decay), Object.keys(shown.decay), true);
  }
  function show() {
    const found = set.rows.find((r) => key(r.formula) === key(box.value));
    $("unknown").hidden = !!found;
    $("result").hidden = !found;
    chips.forEach((c, i) => c.setAttribute("aria-pressed", set.rows[i] === found));
    if (!found) return;
    shown = found;
    const scores = [["Information coefficient", found.ic], ["t statistic", found.ic_t], ["Sharpe a year", found.sharpe],
      ["Turnover a day", found.turnover], [`Deflated Sharpe, ${set.rows.length} tries`, found.deflated]];
    $("scores").replaceChildren(...scores.map(([name, v]) => {
      const box_ = el("div");
      box_.append(el("dt", "", name), el("dd", "", v === null ? "–" : String(v)));
      return box_;
    }));
    charts();
  }
  box.oninput = show;
  box.value = shown.formula;
  show();
  addEventListener("resize", () => !$("result").hidden && charts());
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => !$("result").hidden && charts());
}

const load = (path) => fetch(path).then((r) => {
  if (!r.ok) throw new Error(`${path}: ${r.status}`);
  return r.json();
});
load("data/day.json").then(replay).catch((e) => ($("time").textContent = e.message));
load("data/formulas.json").then(formulas).catch((e) => ($("panel-note").textContent = e.message));
