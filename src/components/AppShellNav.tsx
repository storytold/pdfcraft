import {
  FilePlus2,
  FolderOpen,
  House,
  LayoutGrid,
  Settings,
  Sparkles,
} from 'lucide-react';
import type { HomeTab } from '../types';

interface AppShellNavProps {
  selected: HomeTab;
  onSelect: (tab: HomeTab) => void;
  aiOpen: boolean;
  onToggleAi: () => void;
}

export const NAV_DESTINATIONS: Array<{
  id: HomeTab;
  label: string;
  shortcut: string;
  Icon: typeof House;
}> = [
  { id: 'home', label: 'Home', shortcut: '1', Icon: House },
  { id: 'documents', label: 'Documents', shortcut: '2', Icon: FolderOpen },
  { id: 'create', label: 'Create', shortcut: '3', Icon: FilePlus2 },
  { id: 'tools', label: 'Tools', shortcut: '4', Icon: LayoutGrid },
  { id: 'settings', label: 'Settings', shortcut: '5', Icon: Settings },
];

/**
 * Tablet / Landscape / Desktop persistent Material 3 Expressive Navigation Rail.
 */
export function NavigationRail({ selected, onSelect, aiOpen, onToggleAi }: AppShellNavProps) {
  return (
    <aside
      aria-label="Primary navigation"
      className="no-print hidden h-full w-[88px] shrink-0 flex-col items-center border-r border-[var(--pc-divider)] bg-[var(--pc-surface)] py-4 select-none md:flex"
    >
      <button
        type="button"
        onClick={() => onSelect('home')}
        title="PdfCraft Home"
        aria-label="PdfCraft Home"
        className="mb-6 flex h-11 w-11 items-center justify-center rounded-2xl transition-transform duration-150 hover:scale-105 active:scale-95"
      >
        <img src="/pdfcraft-icon.png" alt="PdfCraft" className="h-9 w-9 rounded-xl" />
      </button>

      <nav className="flex w-full flex-1 flex-col items-center gap-2 px-2">
        {NAV_DESTINATIONS.map(({ id, label, shortcut, Icon }) => {
          const active = selected === id;
          return (
            <button
              key={id}
              type="button"
              aria-current={active ? 'page' : undefined}
              title={`${label} (${shortcut})`}
              onClick={() => onSelect(id)}
              className="group flex min-h-[56px] w-full flex-col items-center justify-center gap-1 rounded-2xl px-1 py-1.5 transition-colors duration-150"
            >
              <span
                className={`flex h-8 w-14 items-center justify-center rounded-full transition-colors duration-150 ${
                  active
                    ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'text-[var(--pc-icon)] group-hover:bg-[var(--pc-surface-raised)]'
                }`}
              >
                <Icon size={20} strokeWidth={active ? 2.2 : 1.75} />
              </span>
              <span
                className={`max-w-full truncate text-[11px] leading-none whitespace-nowrap ${
                  active ? 'font-semibold text-[var(--pc-accent)]' : 'font-medium text-[var(--pc-text-secondary)]'
                }`}
              >
                {label}
              </span>
            </button>
          );
        })}
      </nav>

      <button
        type="button"
        aria-pressed={aiOpen}
        onClick={onToggleAi}
        title="Toggle local assistant panel"
        className={`mt-2 flex min-h-[56px] w-[72px] flex-col items-center justify-center gap-1 rounded-2xl px-1 py-1.5 transition-colors duration-150 ${
          aiOpen
            ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
            : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-text)]'
        }`}
      >
        <Sparkles size={19} strokeWidth={aiOpen ? 2.1 : 1.75} />
        <span className="text-[11px] leading-none font-medium whitespace-nowrap">Assistant</span>
      </button>
    </aside>
  );
}

/**
 * Phone compact Material 3 Expressive bottom navigation bar (5 destinations, >=44px hitboxes).
 */
export function PhoneBottomNav({
  selected,
  onSelect,
}: Pick<AppShellNavProps, 'selected' | 'onSelect'>) {
  return (
    <nav
      aria-label="Primary navigation"
      className="no-print flex h-16 w-full shrink-0 items-center justify-around border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] px-1 pb-[env(safe-area-inset-bottom)] select-none md:hidden"
    >
      {NAV_DESTINATIONS.map(({ id, label, Icon }) => {
        const active = selected === id;
        return (
          <button
            key={id}
            type="button"
            aria-current={active ? 'page' : undefined}
            onClick={() => onSelect(id)}
            className="flex min-h-[48px] min-w-[48px] flex-1 flex-col items-center justify-center gap-1 rounded-xl px-1 transition-opacity active:opacity-75"
          >
            <span
              className={`flex h-7 w-12 items-center justify-center rounded-full transition-colors duration-150 ${
                active ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'text-[var(--pc-icon)]'
              }`}
            >
              <Icon size={20} strokeWidth={active ? 2.2 : 1.75} />
            </span>
            <span
              className={`truncate text-[10.5px] leading-none whitespace-nowrap ${
                active ? 'font-semibold text-[var(--pc-accent)]' : 'font-medium text-[var(--pc-text-secondary)]'
              }`}
            >
              {label}
            </span>
          </button>
        );
      })}
    </nav>
  );
}
