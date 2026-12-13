export interface LogLine {
  key: string;
  time: string;
  level: "trace" | "debug" | "info" | "warn" | "error";
  target: string;
  message: string;
}

/** Compare everything the reader can see, search or copy. Ordering also matters. */
export function sameLogLines(
  previous: readonly LogLine[],
  next: readonly LogLine[],
): boolean {
  return (
    previous === next ||
    (previous.length === next.length &&
      previous.every((line, index) => {
        const current = next[index];
        return (
          current !== undefined &&
          line.key === current.key &&
          line.time === current.time &&
          line.level === current.level &&
          line.target === current.target &&
          line.message === current.message
        );
      }))
  );
}

export function formatLogLine(line: LogLine): string {
  return `[${line.time}][${line.target}][${line.level.toUpperCase()}] ${line.message}`;
}

/** Search the same visible fields that the log viewer copies. */
export function filterLogLines(lines: LogLine[], search: string): LogLine[] {
  const term = search.trim().toLowerCase();
  if (!term) return lines;
  return lines.filter((line) =>
    [line.time, line.target, line.level, line.message].some((field) =>
      field.toLowerCase().includes(term),
    ),
  );
}
