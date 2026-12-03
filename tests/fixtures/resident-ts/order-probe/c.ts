import { first } from "./a";
export const third = first().retries + AbortSignal.timeout(2).aborted;
