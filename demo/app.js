import { engine } from "./engine.js";

// The day the page replays, and the formulas offered first. tests/wasm_expected.py uses the same day.
const DAY = { seed: 11, messages: 12_000, gapUs: 20_000 };
const EXAMPLES = {
  "5-day reversal": "rank(-delta(close, 5))",
  "the same, traded slowly": "decay_linear(rank(-delta(close, 5)), 20)",
  "within each industry": "rank(-indneutralize(delta(close, 5), industry))",
  "reversal on volume": "rank(-delta(close, 3)) * rank(volume / adv20)",
  "gap to average price": "rank((vwap - close) / close)",
  "close within the range": "rank((close - low) / (high - low))",
  "smoothed reversal": "-decay_linear(returns, 8)",
  "price with volume": "-correlation(rank(close), rank(volume), 10)",
  "recent high": "ts_argmax(close, 20) / 20",
  momentum: "scale(mean(returns, 20) / stddev(returns, 20))",
  "calm stocks": "rank(-stddev(returns, 30))",
};

const $ = (id) => document.getElementById(id);
const css = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
const price = (p) => `$${(p / 1e4).toFixed(2)}`;
const shares = (n) => n.toLocaleString("en-US");
const money = (v) => `${v < 0 ? "−" : "+"}$${Math.abs(v / 1e4).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
const el = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};

// Sizes a canvas for the screen's pixels and returns a context that draws in CSS pixels.
function surface(canvas) {
  const ratio = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, h = canvas.clientHeight;
  canvas.width = Math.round(w * ratio);
  canvas.height = Math.round(h * ratio);
  const g = canvas.getContext("2d");
  g.setTransform(ratio, 0, 0, ratio, 0, 0);
  g.font = "12px system-ui, sans-serif";
  return { g, w, h };
}

const PAD = { left: 8, right: 56, top: 10, bottom: 24 };

function market(tw) {
  const canvas = $("heat"), seek = $("seek");
  let run, at = 0, timer = null, view, picture;

  const columns = () => run.time.length;
  const elapsed = (ns) => {
    const s = Math.max(0, (ns - run.time[0]) / 1e9);
    return `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
  };
  const orderAt = (column, side) => run.byColumn[column].find((r) => r[0] === side);
  const waiting = (column, p) => Math.abs(run.grid[column * run.rows + (p - run.low) / run.tick] || 0);

  function replay() {
    const [strategy, back] = document.querySelector("input[name=style]:checked").value.split(" ").map(Number);
    const orderUs = Number(document.querySelector("input[name=delay]:checked").value);
    const start = performance.now();
    run = tw.replay({ strategy, back, orderUs, size: strategy ? 100 : 200, limit: strategy ? 500 : 600 });
    const took = performance.now() - start;
    run.byColumn = run.time.map(() => []);
    run.resting.forEach(([x, ...order]) => run.byColumn[x].push(order));
    seek.max = columns() - 1;
    paint();
    const filled = run.fills.reduce((n, f) => n + f[3], 0);
    const position = run.position.at(-1);
    const holding = position === 0 ? "nothing" : `${shares(Math.abs(position))} shares ${position > 0 ? "long" : "short"}`;
    $("outcome").textContent = run.fills.length
      ? `${run.fills.length} trades of ours, ${shares(filled)} shares. Holding ${holding} at the end, the day came to ${money(run.value)} after fees.`
      : "Not one of our orders traded.";
    $("outcome").title = `${shares(DAY.messages)} messages replayed in ${took.toFixed(0)} ms in this browser`;
  }

  // The bands, one pixel per column and price, drawn once and stretched.
  function paint() {
    picture = document.createElement("canvas");
    picture.width = columns();
    picture.height = run.rows;
    const g = picture.getContext("2d");
    const image = g.createImageData(columns(), run.rows);
    const rgb = (name) => css(name).match(/\w\w/g).map((h) => parseInt(h, 16));
    const colour = { 1: rgb("--bid"), [-1]: rgb("--ask") };
    const sizes = run.grid.filter((v) => v).map(Math.abs).sort((a, b) => a - b);
    const full = sizes[Math.floor(sizes.length * 0.97)] || 1;
    run.grid.forEach((v, i) => {
      if (!v) return;
      const x = Math.floor(i / run.rows), y = run.rows - 1 - (i % run.rows);
      const k = (y * columns() + x) * 4;
      image.data.set(colour[Math.sign(v)], k);
      image.data[k + 3] = 30 + 200 * Math.min(1, Math.abs(v) / full);
    });
    g.putImageData(image, 0, 0);
    draw();
  }

  function draw() {
    view = surface(canvas);
    const { g, w, h } = view;
    const width = w - PAD.left - PAD.right, height = h - PAD.top - PAD.bottom;
    const step = width / columns(), row = height / run.rows;
    const x = (column) => PAD.left + (column + 0.5) * step;
    const y = (p) => PAD.top + height - ((p - run.low) / run.tick + 0.5) * row;
    Object.assign(view, { x, y, step, width });
    g.imageSmoothingEnabled = false;
    g.drawImage(picture, PAD.left, PAD.top, width, height);

    // Prices down the right side, time along the bottom.
    g.fillStyle = css("--soft");
    g.textAlign = "left";
    g.textBaseline = "middle";
    const every = Math.max(1, Math.ceil(22 / row));
    for (let r = 0; r < run.rows; r += every) g.fillText(price(run.low + r * run.tick), w - PAD.right + 8, y(run.low + r * run.tick));
    g.textBaseline = "alphabetic";
    for (let i = 0; i <= 4; i++) {
      const column = Math.min(columns() - 1, Math.round((i * columns()) / 4));
      g.textAlign = i === 0 ? "left" : i === 4 ? "right" : "center";
      g.fillText(elapsed(run.time[column]), i === 0 ? PAD.left : i === 4 ? w - PAD.right : x(column), h - 7);
    }

    // Others' trades, faint rings; a narrow screen has no room for them.
    const narrow = w < 600;
    if (!narrow) {
      g.strokeStyle = css("--ink");
      g.lineWidth = 0.8;
      g.globalAlpha = 0.28;
      for (const [column, p, , n] of run.trades) {
        g.beginPath();
        g.arc(x(column), y(p), Math.min(3.5, 0.8 + Math.sqrt(n) / 20), 0, 7);
        g.stroke();
      }
      g.globalAlpha = 1;
    }

    // Our orders while they wait: a line at their price.
    for (const pass of [[css("--paper"), 6], [css("--ours"), 3]]) {
      g.strokeStyle = pass[0];
      g.lineWidth = pass[1];
      g.beginPath();
      for (const [column, , p] of run.resting) {
        g.moveTo(x(column) - step / 2, y(p));
        g.lineTo(x(column) + step / 2 + 0.6, y(p));
      }
      g.stroke();
    }

    // Our trades.
    run.dots = run.fills.map(([time, side, p, n, passive]) => {
      let column = run.time.findIndex((t) => t >= time);
      if (column < 0) column = columns() - 1;
      return { column, x: x(column), y: y(p), side, p, n, passive, time };
    });
    for (const d of run.dots) {
      g.beginPath();
      g.arc(d.x, d.y, narrow ? 2.8 : 4.5, 0, 7);
      g.fillStyle = css("--ours");
      g.fill();
      g.lineWidth = narrow ? 0.8 : 1.5;
      g.strokeStyle = css("--paper");
      g.stroke();
    }

    // Names on the picture itself, for the first look.
    const label = (text, colour, column, p, align = "left") => {
      g.font = "600 13px system-ui, sans-serif";
      g.textAlign = align;
      g.lineWidth = 4;
      g.strokeStyle = css("--paper");
      g.strokeText(text, x(column), y(p));
      g.fillStyle = colour;
      g.fillText(text, x(column), y(p));
      g.font = "12px system-ui, sans-serif";
    };
    const early = Math.floor(columns() * 0.02), ask = run.ask.slice(0, columns() / 4), bid = run.bid.slice(0, columns() / 4).filter(Boolean);
    label("sellers in line ↓", css("--ask"), early, Math.min(run.low + (run.rows - 2) * run.tick, Math.max(...ask) + 5 * run.tick));
    label("buyers in line ↑", css("--bid"), early, Math.max(run.low + run.tick, Math.min(...bid) - 6 * run.tick));

    // The moment shown.
    g.strokeStyle = css("--ink");
    g.lineWidth = 1.5;
    g.beginPath();
    g.moveTo(x(at), PAD.top);
    g.lineTo(x(at), PAD.top + height);
    g.stroke();
    g.fillStyle = css("--ink");
    g.beginPath();
    g.arc(x(at), PAD.top, 4, 0, 7);
    g.fill();
  }

  // One block for every hundred shares, the front of the line on the left.
  function queues() {
    const blocks = (n, className) => Array.from({ length: Math.ceil(n / 100) }, () => el("i", className));
    const rows = [[-1, "Selling", "--ask"], [1, "Buying", "--bid"]].map(([side, verb, colour]) => {
      const order = orderAt(at, side);
      const row = el("div", "queue");
      const words = el("p");
      const people = el("div", "people");
      people.style.setProperty("--c", `var(${colour})`);
      if (!order) {
        words.append(el("strong", "", `${verb}: no order now`), el("small", "", "Nothing of ours is waiting on this side."));
      } else {
        const [, p, left, ahead] = order;
        const behind = Math.max(0, waiting(at, p) - ahead);
        words.append(el("strong", "", `${verb} ${shares(left)} at ${price(p)}`),
          el("small", "", ahead ? `${shares(ahead)} shares are ahead of us and trade first.` : "Nobody is ahead: we are next."));
        const shown = Math.min(behind, innerWidth < 600 ? 500 : 1500);
        people.append(el("em", "", "front"), ...blocks(ahead, ""), ...blocks(left, "us"), ...blocks(shown, "behind"),
          el("em", "", behind > shown ? `+${shares(behind - shown)}` : "back"));
      }
      row.append(words, people);
      return row;
    });
    $("queues").replaceChildren(...rows);
  }

  function show(column) {
    at = Math.max(0, Math.min(columns() - 1, column));
    seek.value = at;
    $("clock").textContent = `${elapsed(run.time[at])} of ${elapsed(run.time.at(-1))}`;
    draw();
    queues();
  }

  function stop() {
    clearInterval(timer);
    timer = null;
    $("play").textContent = "Play";
  }
  $("play").onclick = () => {
    if (timer) return stop();
    if (at >= columns() - 1) show(0);
    $("play").textContent = "Pause";
    timer = setInterval(() => (at >= columns() - 1 ? stop() : show(at + 1)), 60);
  };
  $("next").onclick = () => {
    stop();
    const later = run.fills.map(([time]) => run.time.findIndex((t) => t >= time)).find((c) => c > at);
    show(later ?? columns() - 1);
  };
  seek.oninput = () => {
    stop();
    show(Number(seek.value));
  };

  function pointer(event) {
    const box = canvas.getBoundingClientRect();
    const px = event.clientX - box.left, py = event.clientY - box.top;
    if (event.buttons & 1) {
      stop();
      show(Math.floor((px - PAD.left) / view.step));
    }
    const near = run.dots.find((d) => Math.hypot(d.x - px, d.y - py) < 9);
    const tip = $("tip");
    tip.hidden = !near;
    if (near) {
      tip.textContent = `We ${near.side > 0 ? "bought" : "sold"} ${shares(near.n)} at ${price(near.p)}, ${near.passive ? "after waiting in line" : "taking what was offered"}`;
      tip.style.left = `${Math.min(near.x + 10, box.width - tip.offsetWidth - 4)}px`;
      tip.style.top = `${Math.max(4, near.y - 34)}px`;
    }
  }
  canvas.addEventListener("pointerdown", pointer);
  canvas.addEventListener("pointermove", pointer);
  canvas.addEventListener("pointerleave", () => ($("tip").hidden = true));

  function again() {
    stop();
    replay();
    show(at);
  }
  document.querySelectorAll("#delay input, #style input").forEach((input) => (input.onchange = again));

  tw.day(DAY.seed, DAY.messages, DAY.gapUs);
  replay();
  // Open on a moment with an order of ours waiting behind others, about half way through.
  const busy = run.byColumn.map((orders, column) => ({ column, ahead: Math.max(0, ...orders.map((o) => o[3])), both: orders.length }))
    .filter((c) => c.both === 2 && c.ahead >= 500 && c.ahead <= 2000);
  show(busy.find((c) => c.column >= columns() * 0.55)?.column ?? Math.floor(columns() / 2));
  return () => {
    paint();
    queues();
  };
}

// One real order beside the copy of it that the simulator follows.
function fills(tw) {
  const run = tw.fills(DAY.seed);
  let shown = 0;
  const rule = () => document.querySelector("input[name=rule]:checked").value;

  // The book around the order as bands, the order as a line with a dot where it traded, and under
  // them the shares ahead of it.
  function draw(canvas, one, ahead, traded) {
    const { g, w, h } = surface(canvas);
    const pad = { left: 8, right: 52, top: 6, bottom: 18 };
    const width = w - pad.left - pad.right;
    const map = (h - pad.top - pad.bottom) * 0.66, queue = h - pad.top - pad.bottom - map - 26;
    const last = one.at.at(-1), first = one.at[0];
    const x = (message) => pad.left + ((message - first) / (last - first || 1)) * width;
    const row = map / one.rows;
    const y = (price) => pad.top + map - ((price - one.low) / run.tick + 0.5) * row;
    const sizes = one.grid.filter((v) => v).map(Math.abs).sort((p, q) => p - q);
    const full = sizes[Math.floor(sizes.length * 0.95)] || 1;
    one.grid.forEach((v, i) => {
      if (!v) return;
      const column = Math.floor(i / one.rows), price = one.low + (i % one.rows) * run.tick;
      const until = column + 1 < one.at.length ? one.at[column + 1] : last;
      g.fillStyle = css(v > 0 ? "--bid" : "--ask");
      g.globalAlpha = 0.12 + 0.6 * Math.min(1, Math.abs(v) / full);
      g.fillRect(x(one.at[column]), y(price) - row / 2, Math.max(1, x(until) - x(one.at[column])), row - 1);
    });
    g.globalAlpha = 1;

    // The order, from when it was placed until it had traded whole, or to the edge.
    const done = traded.find((f) => f[1] >= one.shares);
    const end = done ? done[0] : last;
    g.strokeStyle = css("--ours");
    g.lineWidth = 3;
    g.beginPath();
    g.moveTo(x(one.placed), y(one.price));
    g.lineTo(x(Math.min(end, last)), y(one.price));
    g.stroke();
    g.fillStyle = css("--ours");
    for (const [message] of traded) {
      g.beginPath();
      g.arc(x(Math.min(message, last)), y(one.price), 5, 0, 7);
      g.fill();
    }
    g.fillStyle = css("--soft");
    g.textAlign = "left";
    g.textBaseline = "middle";
    for (let r = 0; r < one.rows; r += 3) g.fillText(price(one.low + r * run.tick), w - pad.right + 6, y(one.low + r * run.tick));

    // The line ahead of it.
    const top = pad.top + map + 26;
    const high = Math.max(1, ...one.known, ...one.guessed);
    const qy = (v) => top + queue - (v / high) * queue;
    g.textBaseline = "alphabetic";
    g.fillText("shares ahead", pad.left, top - 8);
    g.textAlign = "right";
    g.fillText(shares(high), w - pad.right, top - 8);
    g.strokeStyle = css("--line");
    g.lineWidth = 1;
    g.beginPath();
    g.moveTo(pad.left, qy(0));
    g.lineTo(w - pad.right, qy(0));
    g.stroke();
    g.strokeStyle = css("--ink");
    g.lineWidth = 2;
    g.beginPath();
    ahead.forEach((v, i) => {
      const to = Math.min(one.at[i], end);
      if (i) g.lineTo(x(to), qy(ahead[i - 1]));
      g[i ? "lineTo" : "moveTo"](x(to), qy(v));
    });
    g.stroke();
    g.fillStyle = css("--soft");
    g.textAlign = "left";
    g.fillText("placed", x(one.placed), h - 4);
    g.textAlign = "right";
    g.fillText(`${shares(last - one.placed)} messages later`, w - pad.right, h - 4);
  }

  const after = (one, traded) => {
    const done = traded.find((f) => f[1] >= one.shares);
    if (done) return `traded all ${shares(one.shares)} shares ${shares(done[0] - one.placed)} messages after it was placed`;
    const some = traded.at(-1);
    return some ? `traded only ${shares(some[1])} of its ${shares(one.shares)} shares` : "did not trade at all";
  };

  function show() {
    const one = run.examples[shown % run.examples.length];
    const which = rule();
    draw($("was"), one, one.known, one.fills.real);
    draw($("copy"), one, one[which], one.fills[which]);
    const side = one.side > 0 ? "buy" : "sell";
    $("was-says").textContent = `An order to ${side} ${shares(one.shares)} shares at ${price(one.price)}, with ${shares(one.ahead)} ahead of it. It ${after(one, one.fills.real)}.`;
    const same = JSON.stringify(one.fills.real) === JSON.stringify(one.fills[which]);
    $("copy-says").textContent = `The copy ${after(one, one.fills[which])}${same ? ": the same as the real one." : "."}`;
    $("copy-says").className = same ? "ours" : "ask";
    $("which").textContent = `order ${(shown % run.examples.length) + 1} of ${run.examples.length}`;
    const { filled, known, guessed, early, hidden } = run.tally;
    const share = (n) => `${Math.floor((100 * n) / filled)}%`;
    $("tally").textContent = `${shares(filled)} orders of this generated day really traded. A copy that knew the line traded as many shares, starting at the same moment, `
      + `for ${share(known)} of them. One that had only the number of shares ahead did for ${share(guessed)}, and started too early for ${share(early)}. `
      + `Had we just hidden the real order, with nobody trading in its stead, ${share(hidden)} of the copies would have traded at all.`;
  }

  $("another").onclick = () => {
    shown += 1;
    show();
  };
  document.querySelectorAll("#rule input").forEach((input) => (input.onchange = show));
  $("real").hidden = false;
  show();
  return show;
}

// Two late listeners to the same day, by how much of the book each has wrong.
function late(tw) {
  const canvas = $("catch"), slider = $("join-at");
  let run;

  function draw() {
    const { g, w, h } = surface(canvas);
    const pad = { left: 64, right: 8, top: 18, bottom: 22 };
    const high = Math.max(1, ...run.shares, ...run.listening.map((v) => v ?? 0));
    const first = run.time[0], span = run.time.at(-1) - first || 1;
    const x = (t) => pad.left + ((t - first) / span) * (w - pad.left - pad.right);
    const y = (v) => pad.top + (1 - v / high) * (h - pad.top - pad.bottom);
    g.fillStyle = css("--soft");
    g.strokeStyle = css("--line");
    g.textAlign = "right";
    g.textBaseline = "middle";
    const rough = high / 4;
    const scale = 10 ** Math.floor(Math.log10(rough));
    const grid = scale * [1, 2, 5, 10].find((k) => k * scale >= rough);
    for (let v = 0; v <= high; v += grid) {
      g.beginPath();
      g.moveTo(pad.left, y(v));
      g.lineTo(w - pad.right, y(v));
      g.stroke();
      g.fillText(shares(v), pad.left - 8, y(v));
    }
    g.textBaseline = "alphabetic";
    g.textAlign = "left";
    g.fillText("start of the day", pad.left, h - 5);
    g.textAlign = "right";
    g.fillText(`${Math.round(span / 1e9)} seconds later`, w - pad.right, h - 5);
    for (const [t, name, align] of [[run.joined, "join", "right"], [run.arrived, "picture arrives", "left"]]) {
      g.strokeStyle = css("--soft");
      g.beginPath();
      g.moveTo(x(t), pad.top);
      g.lineTo(x(t), h - pad.bottom);
      g.stroke();
      g.textAlign = align;
      g.fillText(name, x(t) + (align === "left" ? 3 : -3), pad.top - 5);
    }
    for (const [values, colour, width] of [[run.shares, "--soft", 1], [run.listening, "--bid", 2], [run.pictured, "--ours", 3]]) {
      g.strokeStyle = css(colour);
      g.lineWidth = width;
      g.globalAlpha = colour === "--soft" ? 0.5 : 1;
      g.beginPath();
      let drawing = false;
      values.forEach((v, i) => {
        if (v === null) return;
        g[drawing ? "lineTo" : "moveTo"](x(run.time[i]), y(v));
        drawing = true;
      });
      g.stroke();
    }
    g.globalAlpha = 1;
  }

  function again() {
    const delayUs = Number(document.querySelector("input[name=wait]:checked").value);
    run = tw.join({ permille: Number(slider.value), delayUs });
    // How long the one that only listens stays wrong.
    const last = run.listening.at(-1);
    const right = run.time[run.listening.findLastIndex((wrong) => wrong > 0) + 1];
    const alone = last
      ? `its book still has ${shares(last)} shares wrong at the end`
      : `its book is not right until ${Math.round((right - run.joined) / 1e9)} seconds after joining`;
    $("caught").textContent = `The picture held ${shares(run.orders)} waiting orders in ${shares(run.bytes)} bytes; ${shares(run.held)} messages were kept while it travelled. `
      + (run.equal ? "From then on the book is the same as one read from the start, after every message." : "The two books differ.")
      + ` Only listening, ${shares(run.unknown)} messages were about orders never seen, and ${alone}.`;
    draw();
  }

  slider.oninput = again;
  document.querySelectorAll("#wait input").forEach((input) => (input.onchange = again));
  $("late").hidden = false;
  again();
  return draw;
}

// The joiner keeps a minus sign on the same line as its number.
const dollars = (v) => `${v < 0 ? "−\u2060" : "+"}$${Math.abs(Math.round(v)).toLocaleString("en-US")}`;
const unsigned = (v) => dollars(v).replace("+", "");
const short = (v) => `${v < 0 ? "−" : ""}$${Math.abs(v).toLocaleString("en-US", { notation: "compact", maximumFractionDigits: 1 })}`;

function research(tw, size) {
  const box = $("formula");
  const key = (s) => s.replace(/\s+/g, "").toLowerCase();
  let account = null, capital = 1e6;
  $("panel-size").textContent = `${size.days} made-up days of ${size.names} stocks`;

  const chips = Object.entries(EXAMPLES).map(([name, formula]) => {
    const button = el("button", "", name);
    button.type = "button";
    button.onclick = () => {
      box.value = formula;
      score();
    };
    return button;
  });
  $("chips").replaceChildren(...chips);

  const less = () => document.querySelector("input[name=habit]:checked").value === "less";

  // The book's value over time: before costs, after every cost, and between them either what is left after
  // the price gap, or what is left when every change is followed.
  function curve() {
    const { g, w, h } = surface($("curve"));
    const aware = account.aware;
    const [before, middle, kept] = less()
      ? [aware.curve, aware.every.curve, aware.less.curve]
      : [account.curve.ideal, account.curve.spread, account.curve.net];
    const lines = [["--bid", before, 2], ["--ask", middle, 2], ["--ours", kept, 3]];
    const all = lines.flatMap(([, values]) => values).map((v) => v * capital);
    const low = Math.min(0, ...all), high = Math.max(0, ...all);
    const pad = { left: 64, right: 8, top: 10, bottom: 22 };
    const count = kept.length;
    const y = (v) => pad.top + ((high - v) / (high - low || 1)) * (h - pad.top - pad.bottom);
    const x = (i) => pad.left + (i / Math.max(1, count - 1)) * (w - pad.left - pad.right);
    g.fillStyle = css("--soft");
    g.strokeStyle = css("--line");
    g.textAlign = "right";
    g.textBaseline = "middle";
    const rough = (high - low || 1) / 5;
    const scale = 10 ** Math.floor(Math.log10(rough));
    const grid = scale * [1, 2, 5, 10].find((k) => k * scale >= rough);
    for (let v = Math.ceil(low / grid) * grid; v <= high; v += grid) {
      g.beginPath();
      g.moveTo(pad.left, y(v));
      g.lineTo(w - pad.right, y(v));
      g.stroke();
      g.fillText(short(v), pad.left - 8, y(v));
    }
    g.textBaseline = "alphabetic";
    g.textAlign = "left";
    g.fillText("start", pad.left, h - 5);
    g.textAlign = "right";
    g.fillText(`${(count / 252).toFixed(0)} years later`, w - pad.right, h - 5);
    g.strokeStyle = css("--soft");
    g.beginPath();
    g.moveTo(pad.left, y(0));
    g.lineTo(w - pad.right, y(0));
    g.stroke();
    for (const [colour, values, width] of lines) {
      g.strokeStyle = css(colour);
      g.lineWidth = width;
      g.beginPath();
      values.forEach((v, i) => g[i ? "lineTo" : "moveTo"](x(i), y(v * capital)));
      g.stroke();
    }
  }

  // Where the money goes, item by item: for one way of trading, or for the two side by side.
  function receipt() {
    const dollarsOf = (v) => v * capital;
    let columns, made;
    if (less()) {
      made = dollarsOf(account.aware.made);
      columns = [account.aware.every, account.aware.less].map((way) => {
        const [spread, impact, borrow, net] = [way.spread, way.impact, way.borrow, way.net].map(dollarsOf);
        return { spread, impact, borrow, net, missed: net + spread + impact + borrow - made, traded: way.traded };
      });
    } else {
      const year = account.yearly;
      made = dollarsOf(year.ideal);
      const [spread, impact, borrow, net] = [year.spread, year.impact, year.borrow, year.net].map(dollarsOf);
      columns = [{ spread, impact, borrow, net, missed: -dollarsOf(year.limit) }];
    }
    const items = [
      ["Made before any cost", "", columns.map(() => made), "before"],
      ["The price gap", "You buy a little above and sell a little below.", columns.map((c) => -c.spread), "gap"],
      ["Your own orders move the price", "The bigger the order, the worse the price you get.", columns.map((c) => -c.impact), "push"],
      ["Borrowing", "Selling shares you do not have means renting them.", columns.map((c) => -c.borrow), "push"],
      [
        less() ? "Trading that waited or was skipped" : "Orders too large for a day",
        less() ? "What holding something else than the rule asked for made or lost." : "Trading that had to wait, for better or worse.",
        columns.map((c) => c.missed),
        "push",
      ],
      ["What you keep", "", columns.map((c) => c.net), "kept"],
    ];
    const widest = Math.max(...items.flatMap((i) => i[2].map(Math.abs))) || 1;
    const rows = items
      .filter(([, , values, kind]) => kind === "before" || kind === "kept" || values.some((v) => Math.abs(v) >= 1))
      .map(([name, why, values, kind]) => {
        const row = el("tr", kind === "kept" ? "total" : "");
        const what = el("th", "", name);
        what.scope = "row";
        if (why) what.append(el("small", "", why));
        row.append(what, ...values.map((v) => el("td", "amount", dollars(v))));
        if (values.length === 1) {
          const bar = el("td", "bar");
          const fill = el("i", kind);
          fill.style.width = `${(100 * Math.abs(values[0])) / widest}%`;
          bar.append(fill);
          row.append(bar);
        }
        return row;
      });
    const table = $("receipt");
    const head = [];
    if (less()) {
      const row = el("tr", "");
      row.append(...["", "Every change", "Only when it pays"].map((text) => el("th", "", text)));
      head.push(row);
      const traded = el("tr", "");
      const what = el("th", "", "Traded a day, of the money");
      what.scope = "row";
      traded.append(what, ...columns.map((c) => el("td", "amount", `${(100 * c.traded).toFixed(1)}%`)));
      rows.push(traded);
    }
    table.tHead.replaceChildren(...head);
    table.tBodies[0].replaceChildren(...rows);
    table.caption.textContent = less()
      ? "A year of this rule, in dollars, counted after the first three months, which the choice has to look back at"
      : "A year of this rule, in dollars";
    $("middle").textContent = less() ? "following every change, after every cost" : "after the price gap";
  }

  const amount = () => (capital >= 1e6 ? `$${capital / 1e6} million` : `$${capital.toLocaleString("en-US")}`);

  function verdict() {
    if (less()) return verdictLess();
    const year = Object.fromEntries(Object.entries(account.yearly).map(([k, v]) => [k, v * capital]));
    const of = amount();
    const paid = year.ideal - year.net;
    if (year.ideal <= 0)
      return `This rule loses money even before costs: ${dollars(year.ideal)} a year on ${of}. Trading it, you end up with ${dollars(year.net)}.`;
    if (year.net > 0)
      return `It survives the costs: ${unsigned(year.ideal)} a year on ${of} before them, ${unsigned(year.net)} after.`;
    const times = paid / year.ideal;
    const more = times >= 2 ? `, ${times.toFixed(0)} times what it made` : "";
    return `The costs ate the profit. On ${of} the rule made ${unsigned(year.ideal)} a year, trading it cost ${unsigned(paid)}${more}, and you end up with ${dollars(year.net)}.`;
  }

  function verdictLess() {
    const { every, less: way, stretches, out } = account.aware;
    const [was, now] = [every.net, way.net].map((v) => Math.round(v * capital));
    if (out === stretches)
      return `Knowing the costs, this rule was never worth trading on ${amount()}: you keep $0 a year instead of ${dollars(was)}.`;
    const traded = `traded ${(100 * way.traded).toFixed(1)}% of the money a day instead of ${(100 * every.traded).toFixed(0)}%`;
    const waited = out ? `, staying out in ${out} of ${stretches} three-month stretches` : "";
    // A book that hardly trades holds old positions, and what those make says little about the rule.
    const after =
      now > 0 && way.traded < 0.01
        ? "It ends above zero, but hardly follows the rule any more: that money owes more to what it happens to hold."
        : now > 0
          ? "It still makes money after every cost."
          : now > was
            ? "Still a loss, only a smaller one."
            : "Here that did not help.";
    return `Trading only when it had paid, the rule ${traded}${waited}: you end up with ${dollars(now)} a year instead of ${dollars(was)}. ${after}`;
  }

  function fail(message) {
    $("wrong").textContent = message;
    $("wrong").hidden = false;
    $("answer").hidden = true;
  }

  function score() {
    const formula = box.value.trim();
    if (!formula) return;
    chips.forEach((c, i) => c.setAttribute("aria-pressed", key(Object.values(EXAMPLES)[i]) === key(formula)));
    capital = Number(document.querySelector("input[name=money]:checked").value);
    const start = performance.now();
    let answer;
    try {
      answer = tw.score([formula]);
      account = tw.costs(formula, { capital });
    } catch (error) {
      const broken = error instanceof WebAssembly.RuntimeError;
      return fail(broken ? "That formula needs more than the engine has here. Reload the page to go on." : error.message.replace("formula 1: ", ""));
    }
    const took = performance.now() - start;
    $("wrong").hidden = true;
    $("answer").hidden = false;
    const report = answer.reports[0];
    if (report.sharpe_day === null) {
      account = null;
      $("verdict").textContent = "This formula never tells one stock from another, so there is nothing to trade.";
      $("receipt").tHead.replaceChildren();
      $("receipt").tBodies[0].replaceChildren();
      $("luck").textContent = $("detail").textContent = "";
      surface($("curve"));
      return;
    }
    receipt();
    $("verdict").textContent = verdict();
    const tries = answer.tried === 1 ? "one try" : `${answer.tried} tries`;
    const sure = report.deflated * 100;
    // A probability this close to one is not certainty, and is not written as if it were.
    const chance = sure > 99 ? "over 99%" : `${sure.toFixed(0)}%`;
    const meaning = sure >= 95 ? "Probably not" : sure >= 50 ? "It could well be" : "So far it cannot be told from luck";
    const sharpe = (report.sharpe_day * Math.sqrt(252)).toFixed(2);
    $("luck").textContent =
      `Is the profit before costs just luck? ${meaning}: counting your ${tries}, the chance it is real is ${chance} (Sharpe ratio ${sharpe} a year).`;
    const value = (v, places) => (v === null ? "none" : v.toFixed(places));
    $("detail").textContent =
      `Information coefficient ${value(report.ic, 4)} (t = ${value(report.ic_t, 1)}); after 1, 2, 5 and 10 days: ` +
      `${report.decay.map((v) => value(v, 3)).join(", ")}. Turns over ${value(report.turnover === null ? null : report.turnover * 100, 0)}% a day. ` +
      `${answer.computed} operations on ${shares(size.days * size.names)} values, ${took.toFixed(0)} ms.`;
    curve();
  }

  $("ask-formula").onsubmit = (event) => {
    event.preventDefault();
    score();
  };
  document.querySelectorAll("#money input, #habit input").forEach((input) => (input.onchange = score));
  box.value = EXAMPLES["5-day reversal"];
  return { score, redraw: () => account && !$("answer").hidden && curve() };
}

async function start() {
  const load = async (path) => {
    const response = await fetch(path);
    if (!response.ok) throw new Error(`${path}: ${response.status}. Build the page first: uv run python demo/build.py`);
    return new Uint8Array(await response.arrayBuffer());
  };
  const tw = await engine(await load("data/tickwork.wasm"));
  $("market").hidden = false;
  const redrawMarket = market(tw);
  const redrawFills = fills(tw);
  // The same day is still loaded in the engine.
  const redrawLate = late(tw);
  $("status").hidden = true;
  const size = tw.panel(await load("data/panel.bin"));
  $("research").hidden = false;
  const formulas = research(tw, size);
  formulas.score();

  let pending;
  const redraw = () => {
    cancelAnimationFrame(pending);
    pending = requestAnimationFrame(() => {
      redrawMarket();
      redrawFills();
      redrawLate();
      formulas.redraw();
    });
  };
  addEventListener("resize", redraw);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", redraw);
}

start().catch((error) => ($("status").textContent = error.message));
