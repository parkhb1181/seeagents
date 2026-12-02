import { useEffect, useRef, type ButtonHTMLAttributes, type ReactNode, type RefObject } from 'react';
import { useT } from '../i18n';
import './common.css';

export function Button({
  variant, small, className, ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: 'primary' | 'danger' | 'danger-quiet';
  small?: boolean;
}) {
  const classes = ['btn', small && 'btn-small', variant && `btn-${variant}`, className];
  return <button className={classes.filter(Boolean).join(' ')} {...props} />;
}

export function IconButton({
  label, tooltip = 'title', className, ...props
}: Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'aria-label'> & {
  label: string;
  tooltip?: 'title' | 'tip' | 'none';
}) {
  return (
    <button
      type="button"
      className={className ? `icon-btn ${className}` : 'icon-btn'}
      aria-label={label}
      title={tooltip === 'title' ? label : undefined}
      data-tip={tooltip === 'tip' ? label : undefined}
      {...props}
    />
  );
}

export function SegmentButton({
  selected, className = 'seg', role, ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { selected: boolean }) {
  return (
    <button
      type="button"
      role={role}
      aria-checked={role === 'radio' ? selected : undefined}
      className={`${className}${selected ? ' on' : ''}`}
      aria-pressed={role === 'radio' ? undefined : selected}
      {...props}
    />
  );
}

interface SegmentOption<T> {
  value: T;
  label: ReactNode;
  title?: string;
  className?: string;
}

export function SegmentedControl<T extends string | number>({
  label, group = 'fieldset', value, options, disabled, onChange,
}: {
  label: string;
  group?: 'fieldset' | 'group' | 'radiogroup';
  value: T | null;
  options: readonly SegmentOption<T>[];
  disabled?: boolean;
  onChange: (value: T) => void;
}) {
  const radio = group === 'radiogroup';
  const buttons = options.map(option => (
    <SegmentButton
      key={option.value}
      selected={value === option.value}
      role={radio ? 'radio' : undefined}
      className={option.className}
      title={option.title}
      disabled={disabled}
      onClick={() => {
        if (!radio || value !== option.value) onChange(option.value);
      }}
    >
      {option.label}
    </SegmentButton>
  ));
  if (group === 'fieldset') {
    return <fieldset className="field segmented"><legend>{label}</legend>{buttons}</fieldset>;
  }
  return <div className={radio ? 'perm-seg' : 'segmented field'} role={group} aria-label={label}>{buttons}</div>;
}

export function InlineError({
  as: Tag = 'p', className, announce = true, children,
}: { as?: 'p' | 'span' | 'div'; className?: string; announce?: boolean; children: ReactNode }) {
  return <Tag className={className ? `inline-error ${className}` : 'inline-error'} role={announce ? 'alert' : undefined}>{children}</Tag>;
}

export function EmptyState({ children, className = 'muted small', role }: {
  children: ReactNode; className?: string; role?: 'status';
}) {
  return <p className={className} role={role}>{children}</p>;
}

export function LoadingMessage({ className }: { className?: string }) {
  const { t } = useT();
  return <p className={className} role="status">{t('common.loading')}</p>;
}

export const DISMISS_MENUS = 'seeagents:dismiss-menus';

/** Inline cards include their trigger in the boundary. Menus handle Escape from inside. */
export function usePopoverDismiss(
  ref: RefObject<HTMLDivElement | null>,
  open: boolean,
  onClose: () => void,
  options?: {
    menu?: boolean;
    trigger?: RefObject<HTMLButtonElement | null>;
    onEscape?: () => void;
  },
) {
  const latest = useRef({ onClose, options });
  latest.current = { onClose, options };
  const menu = options?.menu;
  useEffect(() => {
    if (!open) return;
    const onDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (!ref.current?.contains(target) && !latest.current.options?.trigger?.current?.contains(target)) {
        latest.current.onClose();
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      const { onClose, options } = latest.current;
      if (options?.menu) {
        if (event.isComposing || !ref.current?.contains(event.target as Node)) return;
        event.stopPropagation();
      }
      onClose();
      options?.onEscape?.();
    };
    const dismissMenus = () => latest.current.onClose();
    if (menu) window.addEventListener(DISMISS_MENUS, dismissMenus);
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    return () => {
      if (menu) window.removeEventListener(DISMISS_MENUS, dismissMenus);
      document.removeEventListener('mousedown', onDown, true);
      document.removeEventListener('keydown', onKey, true);
    };
  }, [open, ref, menu]);
}

export function AnchoredPopover({ open, onClose, className, children }: {
  open: boolean; onClose: () => void; className: string; children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  usePopoverDismiss(ref, open, onClose);
  return <div className={className} ref={ref}>{children}</div>;
}

export function ProgressRing({ size, share }: { size: number; share: number }) {
  const radius = 5.2;
  const circumference = 2 * Math.PI * radius;
  return (
    <svg width={size} height={size} viewBox="0 0 14 14" aria-hidden="true">
      <circle cx="7" cy="7" r={radius} fill="none" stroke="currentColor" strokeOpacity="0.2" strokeWidth="2" />
      <circle
        cx="7"
        cy="7"
        r={radius}
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeDasharray={`${circumference * share} ${circumference}`}
        transform="rotate(-90 7 7)"
      />
    </svg>
  );
}
