export interface LogLine {
  key: string;
  time: string;
  level: "trace" | "debug" | "info" | "warn" | "error";
  target: string;
  message: string;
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
