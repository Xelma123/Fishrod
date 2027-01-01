// The sound of a brilliant move: a short recording or, if that cannot be had, a
// quick rising run of small bells that is made on the spot.

const RECORDING = "brilliant.m4a";
// It is a quiet one.
const RECORDING_VOLUME = 1.6;

// The bells: pitch in hertz, when each is struck and how long it rings, in
// seconds, and how loud it is.
const BELLS = [
  [783.99, 0, 0.3, 0.5],
  [1174.66, 0.07, 0.3, 0.55],
  [1318.51, 0.14, 0.35, 0.6],
  [1975.53, 0.22, 1.1, 0.8],
  [2637.02, 0.34, 1.4, 0.35],
];
// What makes a tone sound like a bell: overtones that are no multiples of it,
// each with its share of the loudness and of the time that it rings.
const OVERTONES = [
  [1, 1, 1],
  [2.76, 0.25, 0.45],
  [5.4, 0.08, 0.2],
];
const VOLUME = 0.38;
// A faint echo gives it some room.
const ECHO_SECONDS = 0.13;
const ECHO_SHARE = 0.22;

function playRecording(context, buffer) {
  const source = new AudioBufferSourceNode(context, { buffer });
  source.connect(new GainNode(context, { gain: RECORDING_VOLUME })).connect(context.destination);
  source.start();
}

function playBells(context) {
  const start = context.currentTime;
  const out = new GainNode(context, { gain: VOLUME });
  const echo = new DelayNode(context, { delayTime: ECHO_SECONDS });
  const share = new GainNode(context, { gain: ECHO_SHARE });
  out.connect(context.destination);
  out.connect(echo).connect(share).connect(echo);
  share.connect(context.destination);
  for (const [pitch, delay, length, loudness] of BELLS) {
    for (const [ratio, part, life] of OVERTONES) {
      const [from, to] = [start + delay, start + delay + length * life];
      const level = new GainNode(context, { gain: 0 });
      level.gain.setValueAtTime(0, from);
      level.gain.linearRampToValueAtTime(loudness * part, from + 0.005);
      level.gain.exponentialRampToValueAtTime(0.0001, to);
      const tone = new OscillatorNode(context, { frequency: pitch * ratio });
      tone.connect(level).connect(out);
      tone.start(from);
      tone.stop(to);
    }
  }
}

// How long either of them takes at most, and how long to wait for the
// loudspeaker to wake up and for the recording to arrive, in milliseconds.
const SOUND_MS = 2500;
const WAKING_MS = 500;

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// The recording, ready to be played in an audio context, or null.
async function load(context) {
  try {
    const response = await fetch(RECORDING);
    return await context.decodeAudioData(await response.arrayBuffer());
  } catch {
    return null;
  }
}

// The loudspeaker. Browsers only let a page be heard once it has been touched,
// and each has its own idea of which events show that.
export class Speaker {
  static EVENTS = ["pointerdown", "touchend", "click", "keydown"];

  #context = null;
  #recording = null;
  #isUnlocked = false;
  #sleep;

  // To be called while such an event is being handled, every time.
  unlock() {
    if (this.#isUnlocked) return;
    if (!this.#context) {
      this.#context = new AudioContext();
      this.#recording = load(this.#context);
    }
    const onRunning = () => {
      this.#isUnlocked = true;
      this.#sleepSoon();
    };
    this.#context.resume().then(onRunning, () => {});
  }

  async brilliant() {
    const context = this.#context;
    if (!context) return;
    clearTimeout(this.#sleep);
    let recording = null;
    const isLoaded = this.#recording.then((buffer) => (recording = buffer));
    await Promise.race([Promise.all([context.resume(), isLoaded]), wait(WAKING_MS)]).catch(() => {});
    if (context.state === "running") {
      if (recording) playRecording(context, recording);
      else playBells(context);
    }
    this.#sleepSoon();
  }

  // Silence would cost a phone its battery too.
  #sleepSoon() {
    clearTimeout(this.#sleep);
    this.#sleep = setTimeout(() => this.#context.suspend().catch(() => {}), SOUND_MS);
  }
}
