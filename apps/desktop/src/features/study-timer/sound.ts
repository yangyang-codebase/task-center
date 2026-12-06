// One local chime at a time. The timer's start gesture unlocks Web Audio.
export function createStudySound() {
  let context: AudioContext | undefined;
  let current: { output: GainNode; notes: OscillatorNode[] } | undefined;

  function stop() {
    if (!current) return;
    current.output.disconnect();
    for (const note of current.notes) {
      try { note.stop(); } catch { /* already ended */ }
    }
    current = undefined;
  }

  function getContext() {
    try {
      context ??= new AudioContext();
      if (context.state === 'suspended') void context.resume().catch(() => {});
      return context;
    } catch {
      return undefined;
    }
  }

  function play(repetitions: number) {
    stop();
    const audio = getContext();
    if (!audio) return;

    const output = audio.createGain();
    output.gain.value = 0.15;
    output.connect(audio.destination);
    const notes: OscillatorNode[] = [];
    const first = audio.currentTime + 0.025;

    for (let repeat = 0; repeat < repetitions; repeat++) {
      [523.25, 659.25, 783.99].forEach((frequency, index) => {
        const at = first + repeat * 1.65 + index * 0.16;
        const note = audio.createOscillator();
        const envelope = audio.createGain();
        note.type = 'sine';
        note.frequency.value = frequency;
        envelope.gain.setValueAtTime(0, at);
        envelope.gain.linearRampToValueAtTime(0.65, at + 0.025);
        envelope.gain.exponentialRampToValueAtTime(0.001, at + 0.45);
        note.connect(envelope);
        envelope.connect(output);
        note.start(at);
        note.stop(at + 0.46);
        notes.push(note);
        note.onended = () => {
          note.disconnect();
          envelope.disconnect();
          if (note === notes.at(-1) && current?.output === output) {
            output.disconnect();
            current = undefined;
          }
        };
      });
    }
    current = { output, notes };
  }

  function dispose() {
    stop();
    if (context) void context.close().catch(() => {});
    context = undefined;
  }

  return { prepare: getContext, play, stop, dispose };
}
