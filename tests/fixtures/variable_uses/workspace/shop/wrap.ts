export function wrap<T>(given: T): T {
  return given;
}
export function connect(_state: unknown) {
  return wrap;
}
