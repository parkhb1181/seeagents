import { useId, useRef, type ButtonHTMLAttributes, type ComponentPropsWithRef, type ReactNode } from 'react';
import { usePopoverFocus } from './usePopoverFocus';
import { useT } from '../i18n';
import './common.css';

export function Button({
  variant, small, className, ...props
}: ComponentPropsWithRef<'button'> & {
  variant?: 'primary' | 'danger' | 'danger-quiet';
  small?: boolean;
}) {
  const classes = ['btn', small && 'btn-small', variant && `btn-${variant}`, className];
  return <button className={classes.filter(Boolean).join(' ')} {...props} />;
}

export function IconButton({
  label, tooltip = 'title', className, ...props
}: Omit<ComponentPropsWithRef<'button'>, 'aria-label'> & {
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
  const name = useId();
  if (group === 'radiogroup') {
    return <div className="perm-seg" role={group} aria-label={label}>
      {options.map(option => (
        <label key={option.value} className={`${option.className ?? 'seg'}${value === option.value ? ' on' : ''}`} title={option.title}>
          <input type="radio" className="sr-only" name={name} checked={value === option.value}
            disabled={disabled} onChange={() => onChange(option.value)}
            // A shown default may not have been explicitly picked yet; allow
            // selecting the checked radio as well.
            onClick={() => { if (value === option.value) onChange(option.value); }} />
          {option.label}
        </label>
      ))}
    </div>;
  }
  const buttons = options.map(option => (
    <SegmentButton
      key={option.value}
      selected={value === option.value}
      className={option.className}
      title={option.title}
      disabled={disabled}
      onClick={() => onChange(option.value)}
    >
      {option.label}
    </SegmentButton>
  ));
  if (group === 'fieldset') {
    return <fieldset className="field segmented"><legend>{label}</legend>{buttons}</fieldset>;
  }
  return <div className="segmented field" role={group} aria-label={label}>{buttons}</div>;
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

export function AnchoredPopover({ open, onClose, className, children }: {
  open: boolean; onClose: () => void; className: string; children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  usePopoverFocus(ref, open, onClose);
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
