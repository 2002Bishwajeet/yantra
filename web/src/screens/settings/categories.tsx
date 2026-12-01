import type { ComponentType, ReactNode } from 'react'
import { Bell, Bot, Handshake, Info, KeyRound, Palette, Plug, SlidersHorizontal } from 'lucide-react'
import { About } from './About'
import { Agents } from './Agents'
import { Appearance } from './Appearance'
import { Delegations } from './Delegations'
import { Devices } from './Devices'
import { General } from './General'
import { Notifications } from './Notifications'
import { Providers } from './Providers'

export type Category = {
  id: string
  label: string
  /** Workspace is what the dashboard does; Appliance is the daemon itself. */
  group: 'Workspace' | 'Appliance'
  icon: ReactNode
  blurb: string
  Screen: ComponentType
}

/** The register's categories, in the boards' order; Devices is ADR-0044's and Delegations is ADR-0049's. */
export const CATEGORIES: readonly Category[] = [
  {
    id: 'general',
    label: 'General',
    group: 'Workspace',
    icon: <SlidersHorizontal />,
    blurb: 'Where clones land and what a new session assumes before you change anything.',
    Screen: General,
  },
  {
    id: 'notifications',
    label: 'Notifications',
    group: 'Workspace',
    icon: <Bell />,
    blurb: 'What reaches your phone when the dashboard is not open.',
    Screen: Notifications,
  },
  {
    id: 'providers',
    label: 'Providers',
    group: 'Workspace',
    icon: <Plug />,
    blurb: 'Where repositories and models come from. Yantra signs in to GitHub itself; agents use the sign-ins on each machine.',
    Screen: Providers,
  },
  {
    id: 'agents',
    label: 'Agents',
    group: 'Workspace',
    icon: <Bot />,
    blurb: 'What a session can start.',
    Screen: Agents,
  },
  {
    id: 'appearance',
    label: 'Appearance',
    group: 'Workspace',
    icon: <Palette />,
    blurb: 'How the dashboard looks on this device.',
    Screen: Appearance,
  },
  {
    id: 'devices',
    label: 'Devices',
    group: 'Appliance',
    icon: <KeyRound />,
    blurb: 'The passkeys that open Yantra, and the devices they signed in.',
    Screen: Devices,
  },
  {
    id: 'delegations',
    label: 'Delegations',
    group: 'Appliance',
    icon: <Handshake />,
    blurb: 'The hub accounts that may start Chat threads for you, and what each one did.',
    Screen: Delegations,
  },
  {
    id: 'about',
    label: 'About',
    group: 'Appliance',
    icon: <Info />,
    blurb: 'The Yantra version on the appliance, and its updates.',
    Screen: About,
  },
]

export const GROUPS = ['Workspace', 'Appliance'] as const

export const categoryOf = (id: string | undefined) => CATEGORIES.find((one) => one.id === id)
