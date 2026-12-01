/*
 * The tool line adapts T3 Code's work log rows, one quiet row for each call:
 * https://github.com/pingdotgg/t3code/blob/main/apps/web/src/components/chat/TimelineWorkGroupRows.tsx
 * https://github.com/pingdotgg/t3code/blob/main/apps/web/src/components/chat/WorkLog.tsx
 * Copyright (c) 2026 T3 Tools Inc. Used under the MIT licence; the full text is in
 * THIRD_PARTY_NOTICES.md at the repository root.
 */
import { useId, useState, type ReactNode } from 'react'
import { ChevronDown } from 'lucide-react'
import type { Harness, ItemType } from '@/api/thread'
import { State, type MarkState } from '@/m3/mark/Mark'
import { Mono, Text } from '@/m3/text/Text'
import type { Tool } from './timeline'
import { sudoCommand, type Sudo } from './sudo'

const KIND: Record<ItemType, string> = {
  command_execution: 'Command',
  file_change: 'File change',
  web_search: 'Web',
  dynamic_tool_call: 'Tool',
}

// A call that finished says nothing: only a running or a failed one earns a mark.
const MARK: Partial<Record<Tool['status'], { state: MarkState; word: string }>> = {
  inProgress: { state: 'running', word: 'Running' },
  failed: { state: 'failed', word: 'Failed' },
}

/** One call as a quiet row. It opens to the full command, the output and, for sudo, the owner's offer. */
export function ToolLine(props: {
  tool: Tool
  harness: Harness | null
  /** What a sudo command offers the owner (ADR-0046). A reader who is not the owner gets none. */
  owner?: (sudo: Sudo) => ReactNode
}) {
  const { tool, harness, owner } = props
  const [open, setOpen] = useState(false)
  const body = useId()
  const mark = MARK[tool.status]
  const sudo = sudoCommand(tool, harness)
  return (
    <article className="chat__tool-line" data-status={tool.status}>
      <button
        aria-controls={body}
        aria-expanded={open}
        className="chat__tool-toggle"
        onClick={() => setOpen(!open)}
        type="button"
      >
        <Text className="chat__tool-kind" scale="label-medium" tone="variant">
          {KIND[tool.itemType]}
        </Text>
        <Mono className="chat__tool-name" clip>
          {tool.title}
        </Mono>
        {mark ? (
          <State size="small" state={mark.state}>
            {mark.word}
          </State>
        ) : null}
        <ChevronDown aria-hidden="true" className="chat__tool-chevron" size={18} />
      </button>
      <div className="chat__tool-body" hidden={!open} id={body}>
        {tool.title ? <Mono className="chat__tool-title chat__code">{tool.title}</Mono> : null}
        {sudo && owner ? owner(sudo) : null}
        {tool.output ? (
          <>
            <Text scale="label-medium" tone="variant">
              Output
            </Text>
            <pre className="chat__tool-output">{tool.output}</pre>
          </>
        ) : null}
      </div>
    </article>
  )
}
