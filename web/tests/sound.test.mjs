// The sound of a brilliant move, with stand-ins for the browser's audio.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Speaker } from "../www/sound.js";

const settle = () => new Promise((resolve) => setImmediate(resolve));

// Whether the browser lets the page be heard, and whether the recording can be
// had.
let isAllowed = false;
let isFound = true;
// What has been played: the tones of the bells, and recordings.
let tones = [];
let played = [];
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
globalThis.AudioBufferSourceNode = class extends Node {
  constructor(context, { buffer }) {
    super();
    this.buffer = buffer;
  }
  start() {
    played.push(this.buffer);
  }
};
globalThis.fetch = async (name) => ({ arrayBuffer: async () => name });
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
  async decodeAudioData(data) {
    if (!isFound) throw new Error("not a sound");
    return `decoded ${data}`;
  }
};

function start(t, { found }) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  isAllowed = false;
  isFound = found;
  contexts = [];
  const speaker = new Speaker();
  // Rings, and returns what could be heard.
  const ring = async () => {
    [tones, played] = [[], []];
    speaker.brilliant();
    await settle();
    t.mock.timers.tick(500);
    await settle();
    return [tones.length, ...played];
  };
  return { speaker, ring };
}

test("the speaker waits for the browser's leave", async (t) => {
  const { speaker, ring } = start(t, { found: true });
  assert.deepEqual(await ring(), [0], "nothing has been touched yet");
  // The first event does not count for this browser, the second does.
  speaker.unlock();
  await settle();
  assert.deepEqual(await ring(), [0]);
  isAllowed = true;
  speaker.unlock();
  await settle();
  assert.equal(contexts.length, 1);
  assert.deepEqual(await ring(), [0, "decoded brilliant.m4a"]);
  // In between it sleeps, and it wakes up by itself.
  t.mock.timers.tick(2500);
  await settle();
  assert.equal(contexts[0].state, "suspended");
  assert.deepEqual(await ring(), [0, "decoded brilliant.m4a"]);
});

test("without the recording there are bells", async (t) => {
  const { speaker, ring } = start(t, { found: false });
  isAllowed = true;
  speaker.unlock();
  await settle();
  assert.deepEqual(await ring(), [15]);
  for (const { from, to, frequency } of tones) {
    assert.ok(from >= 7 && to > from && to < 9.5 && frequency < 20_000);
  }
});
