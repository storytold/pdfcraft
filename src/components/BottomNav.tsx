import { Folder, House, LayoutGrid, Search } from 'lucide-react';

export type LegacyHomeTab = 'home' | 'files' | 'tools' | 'search';

interface BottomNavProps {
  selected: LegacyHomeTab;
  onSelect: (tab: LegacyHomeTab) => void;
}

const ITEMS: Array<{ id: LegacyHomeTab; label: string; Icon: typeof House }> = [
  { id: 'home', label: 'Home', Icon: House },
  { id: 'files', label: 'Files', Icon: Folder },
  { id: 'tools', label: 'Tools', Icon: LayoutGrid },
  { id: 'search', label: 'Search', Icon: Search },
];

export function BottomNav({ selected, onSelect }: BottomNavProps) {
  return (
    <nav
      aria-label="Primary navigation"
      className="flex h-[61px] w-full shrink-0 items-center justify-evenly border-t border-[var(--pc-divider)] bg-[var(--pc-home)] select-none"
    >
      {ITEMS.map(({ id, label, Icon }) => {
        const active = selected === id;
        const color = active ? 'var(--pc-tool-accent)' : 'var(--pc-icon)';
        return (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={active}
            onClick={() => onSelect(id)}
            className="flex h-full flex-1 flex-col items-center justify-center gap-[5px] transition-opacity active:opacity-70"
            style={{ color }}
          >
            <Icon size={22} strokeWidth={active ? 2.2 : 1.8} />
            <span className="text-[11px] leading-none font-medium">{label}</span>
          </button>
        );
      })}
    </nav>
  );
}
