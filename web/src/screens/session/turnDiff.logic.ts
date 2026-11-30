/** The paths a unified diff names. */
export function filesOf(unified: string): string[] {
  const files: string[] = []
  for (const text of unified.split('\n')) {
    if (text.startsWith('diff --git ')) {
      files.push(/ b\/(.+)$/.exec(text)?.[1] ?? text.slice('diff --git '.length))
    }
  }
  return files
}
