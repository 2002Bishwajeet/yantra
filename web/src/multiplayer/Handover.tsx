import { Button } from '@/m3/button/Button'
import { Card } from '@/m3/card/Card'
import { ErrorSurface } from '@/m3/error-surface/ErrorSurface'
import { Text } from '@/m3/text/Text'
import { useDriver } from './hooks'
import './Handover.css'

/** The owner's banner while a guest has the controls (ADR-0048 decision 6):
 *  who has them, what the field does now, and *Take back*. */
export function Handover(props: { workspace: string; thread: string; guest: string }) {
  const { workspace, thread, guest } = props
  const drive = useDriver(workspace, thread)
  return (
    <Card className="handover" render={<section aria-label="Controls" />} surface="tertiary">
      <div className="handover__row">
        <div className="handover__text">
          <Text emphasized render={<p />} scale="title-small">
            {guest} has the controls
          </Text>
          <Text render={<p />} scale="body-small">
            Your message goes out as a comment. You still approve each step.
          </Text>
        </div>
        <Button disabled={drive.isPending} onClick={() => drive.mutate(null)}>
          {drive.isPending ? 'Taking back…' : 'Take back'}
        </Button>
      </div>
      {drive.error ? <ErrorSurface.Inline error={drive.error} title="The controls were not taken back" /> : null}
    </Card>
  )
}
