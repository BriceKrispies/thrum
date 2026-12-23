// Grows bodies on a thread of its own, so that the creature on the page never has to stop for it.
import init, { grow } from "./pkg/thrum_creatures.js";

const ready = init();
onmessage = async ({ data }) => {
  await ready;
  try {
    const body = grow(data);
    postMessage({ body }, [body.buffer]);
  } catch (e) {
    postMessage({ wrong: String(e) });
  }
};
