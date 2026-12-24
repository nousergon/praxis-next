// Shows /data as text. What strangers wrote in an issue never becomes part of the page's code.
"use strict";

const at = (id) => document.getElementById(id);
const make = (tag, text = "", kind = "") => Object.assign(document.createElement(tag), { textContent: text, className: kind });
const words = (name) => (typeof name === "string" ? name : Object.values(name ?? {})[0] ?? "").replaceAll("_", " ");
const time = (seconds) =>
  seconds == null ? "" : seconds < 5400 ? `${Math.ceil(seconds / 60)} min` : seconds < 172800 ? `${Math.round(seconds / 3600)} h` : `${Math.round(seconds / 86400)} days`;
const dollars = (cost, unknown, sessions) => {
  const sum = `$${(cost / 1e6).toFixed(2)}`;
  return !sessions ? "" : !unknown ? sum : unknown === sessions ? "unknown" : `over ${sum}`;
};
const share = (part, all) => (all < 10 ? `${part} of ${all}, too few to say` : `${Math.round((100 * part) / all)}% of ${all}`);

const NUMBERS = ["Drafts", "Time", "Cost", "Sessions", "Tokens", "Time each", "Cost each"];

function table(id, heads, rows, nothing) {
  const line = (tag, cells) => {
    const row = make("tr");
    row.append(...cells.map((cell, place) => {
      const kind = NUMBERS.includes(heads[place]) ? "number" : "";
      if (!(cell instanceof Node)) return make(tag, cell, kind);
      const around = make(tag, "", kind);
      around.append(cell);
      return around;
    }));
    return row;
  };
  at(id).replaceChildren(...(rows.length ? [line("th", heads), ...rows.map((row) => line("td", row))] : [line("td", [nothing])]));
}

const show = (item) => {
  const button = make("button", item);
  button.onclick = async () => {
    const answer = await fetch(`/log/${item.replace("#", "/")}`);
    const dialog = document.querySelector("dialog");
    dialog.querySelector("h2").textContent = item;
    const steps = answer.ok ? await answer.json() : [];
    dialog.querySelector("div").replaceChildren(...steps.flatMap(({ at, stage, event }) => {
      const { kind, detail, ...rest } = event;
      const more = Object.entries(rest).filter(([, value]) => value !== null).map(([name, value]) => `${words(name)}: ${typeof value === "string" ? value : JSON.stringify(value)}`);
      return [make("div", `${new Date(`${at.replace(" ", "T")}Z`).toLocaleString()}: ${words(kind)}, now ${words(stage)}`), make("pre", [...more, detail].filter(Boolean).join("\n"))];
    }));
    if (!dialog.open) dialog.showModal();
  };
  return button;
};

const writer = (round) => round.sessions.findLast((work) => work.role === "writer")?.agent.model ?? "";
const cost = (round) => {
  const known = round.sessions.filter((work) => work.cost != null);
  return dollars(known.reduce((sum, work) => sum + work.cost, 0), round.sessions.length - known.length, round.sessions.length);
};

function days(rounds, period) {
  const finished = rounds.filter((round) => ["landed", "already_done"].includes(round.stage)).map((round) => round.ended);
  const day = (time) => new Date(time).setHours(0, 0, 0, 0);
  const today = day(Date.now());
  const first = period === "all" ? Math.min(today, ...finished.map(day)) : new Date(today).setDate(new Date(today).getDate() - period + 1);
  const all = [];
  for (let next = new Date(first); next <= today; next.setDate(next.getDate() + 1)) all.push(+next);
  const counts = all.slice(-90).map((start) => [start, finished.filter((time) => day(time) === start).length]);
  const most = Math.max(1, ...counts.map(([, count]) => count));
  at("days").replaceChildren(...counts.map(([start, count]) => {
    const slot = make("div");
    slot.title = `${new Date(start).toLocaleDateString()}: ${count} finished`;
    const bar = make("i");
    bar.style.height = `${(100 * count) / most}%`;
    slot.append(bar);
    return slot;
  }));
  const [from, to] = at("range").children;
  from.textContent = new Date(counts[0][0]).toLocaleDateString();
  to.textContent = `today, ${counts.at(-1)[1]} finished. The most in a day was ${most === 1 && !finished.length ? 0 : most}`;
}

async function look() {
  const period = at("period").value;
  let data;
  try {
    const answer = await fetch(`/data/${period}`);
    if (!answer.ok) throw new Error(await answer.text());
    data = await answer.json();
  } catch (error) {
    at("state").textContent = `the dashboard can't read Shipru's record: ${error.message}`;
    at("state").className = "lost";
    return;
  }
  const { state, metrics: { total, models, rounds }, comparison } = data;
  at("state").textContent = state;
  at("state").className = state.replace(" ", "-");

  const tile = (value, what) => {
    const box = make("div");
    box.append(make("b", value), make("small", what));
    return box;
  };
  const finished = total.landed + total.already_done;
  at("tiles").replaceChildren(
    tile(finished, `finished of ${total.taken} taken`),
    tile(total.unaided, "landed with nobody's help"),
    tile(total.already_done, "were done already"),
    tile(total.stopped, "stopped, need a person"),
    tile(time(total.median_seconds_to_land) || "none yet", "from label to landed, half were faster"),
    tile(dollars(total.used.cost, total.used.unknown_cost, total.used.sessions) || "$0.00", "spent, failed drafts included"),
    tile(total.aged ? `${total.standing} of ${total.aged}` : "none yet", "still stand two weeks after landing"),
  );
  days(rounds, period);

  const waiting = rounds.filter((round) => !round.ended);
  table("now", ["Issue", "Stage", "Taken", "Writer", "Drafts", "What holds it up"],
    waiting.map((round) => [show(round.item), words(round.stage), `${time((Date.now() - round.taken) / 1000)} ago`, writer(round),
      round.drafts, round.trouble ? `${words(round.trouble)}, ${round.tries} times` : ""]),
    "Nothing to do. Label an issue, and Shipru takes it.");
  const ended = rounds.filter((round) => round.ended).sort((one, other) => other.ended - one.ended).slice(0, 50);
  table("ended", ["Issue", "How it ended", "When", "Writer", "Drafts", "Time", "Cost"],
    ended.map((round) => [show(round.item), words(round.stage) + (round.why ? `: ${words(round.why)}` : ""), new Date(round.ended).toLocaleString(),
      writer(round), round.drafts, time((round.ended - round.taken) / 1000), cost(round)]),
    "Nothing has finished in this time.");
  table("models", ["Model", "Role", "Sessions", "Time", "Tokens", "Cost", "Landed"],
    models.map(({ model, role, used, ended, landed }) => [model, role, used.sessions, time(used.seconds),
      used.unknown_tokens === used.sessions ? "unknown" : (used.tokens.input + used.tokens.output).toLocaleString(),
      dollars(used.cost, used.unknown_cost, used.sessions), role === "writer" ? share(landed, ended) : ""]),
    "No model has worked in this time.");
  table("compared", ["Model", "Solved", "Time each", "Cost each"],
    comparison.models.map(({ model, tried, solved, seconds, cost, unknown_cost }) => [model, share(solved, tried),
      tried ? time(seconds / tried) : "", tried ? dollars(cost / tried, unknown_cost, tried) : ""]),
    "No comparison yet.");
}

at("period").value = localStorage.getItem("period") ?? "30";
at("period").onchange = () => {
  localStorage.setItem("period", at("period").value);
  look();
};
look();
setInterval(() => document.hidden || look(), 10_000);
