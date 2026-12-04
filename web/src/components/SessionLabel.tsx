/** A single title line; flat pickers can include the project for context. */
export function SessionLabel({ title, project, className = '', titleClassName = '' }: {
  title: string;
  project?: string | null;
  className?: string;
  titleClassName?: string;
}) {
  return (
    <span className={`session-label ${className}`.trim()}>
      <span className={`session-label-title ${titleClassName}`.trim()}>{title}</span>
      {project && <span className="session-label-project">{project}</span>}
    </span>
  );
}
