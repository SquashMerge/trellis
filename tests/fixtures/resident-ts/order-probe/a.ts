export function first() { const s = AbortSignal.timeout(5); return { s, retries: 1 }; }
