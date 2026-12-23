// A sentence that nobody has said. It shows what Quell does before there is any other sound.

const voice = Array.from({ length: 400 }, (_, at) => 0.1 * Math.sqrt(Math.max(0, Math.sin(at / 12 + 1.5 * Math.sin(at / 27)))));

export const EXAMPLE = { before: voice.map((loudness) => 0.04 + 5 * loudness), after: voice, side: "after" };
