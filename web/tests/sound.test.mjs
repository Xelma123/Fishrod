// The sound of a brilliant move, with stand-ins for the browser's audio.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Speaker } from "../www/sound.js";

const settle = () => new Promise((resolve) => setImmediate(resolve));

// Whether the browser lets the page be heard.
let isAllowed = false;
let tones = [];
let contexts = [];

class Parameter {
  steps = [];
  setValueAtTime(value, time) {
    this.steps.push([value, time]);
  }
  linearRampToValueAtTime(value, time) {
    this.steps.push([value, time]);
  }
  exponentialRampToValueAtTime(value, time) {
    assert.ok(value > 0, "it cannot end at zero");
    this.steps.push([value, time]);
  }
}

class Node {
  gain = new Parameter();
  connect(next) {
    return next;
  }
}

globalThis.GainNode = globalThis.DelayNode = Node;
globalThis.OscillatorNode = class extends Node {
  constructor(context, { frequency }) {
    super();
    tones.push(this);
    this.frequency = frequency;
  }
  start(time) {
    this.from = time;
  }
  stop(time) {
    this.to = time;
  }
};
globalThis.AudioContext = class {
  state = "suspended";
  currentTime = 7;
  destination = new Node();
  constructor() {
    contexts.push(this);
  }
  async resume() {
    if (!isAllowed) await new Promise(() => {});
    this.state = "running";
  }
  async suspend() {
    this.state = "suspended";
  }
};

test("the speaker waits for the browser's leave", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const speaker = new Speaker();
  const ring = async () => {
    tones = [];
    speaker.brilliant();
    await settle();
    t.mock.timers.tick(300);
    await settle();
    return tones.length;
  };
  assert.equal(await ring(), 0, "nothing has been touched yet");
  // The first event does not count for this browser, the second does.
  speaker.unlock();
  await settle();
  assert.equal(await ring(), 0);
  isAllowed = true;
  speaker.unlock();
  await settle();
  assert.equal(contexts.length, 1);
  assert.equal(await ring(), 15);
  for (const { from, to, frequency } of tones) {
    assert.ok(from >= 7 && to > from && to < 9.5 && frequency < 20_000);
  }
  // In between it sleeps, and it wakes up by itself.
  t.mock.timers.tick(2500);
  await settle();
  assert.equal(contexts[0].state, "suspended");
  assert.equal(await ring(), 15);
});
