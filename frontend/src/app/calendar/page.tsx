'use client'

// AIWAH: your Google Calendar as a week, month or agenda, with who is invited.

import { CalendarView } from '@/components/aiwah/calendar/CalendarView'
import { useSidebar } from '@/components/Sidebar/SidebarProvider'

export default function CalendarPage() {
  const { handleRecordingToggle } = useSidebar()

  return (
    <div className="flex h-screen flex-col gap-4 bg-background px-8 pt-10 pb-6">
      <header>
        <h1 className="font-display text-2xl font-semibold tracking-tight text-foreground">Calendar</h1>
        <p className="mt-1.5 text-sub text-muted-foreground">Your meetings and who is invited. Click one to join or record it.</p>
      </header>
      <CalendarView onRecord={handleRecordingToggle} />
    </div>
  )
}
