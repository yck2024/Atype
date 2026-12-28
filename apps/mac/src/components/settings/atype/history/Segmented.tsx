/** A small either/or switch. */
export const Segmented = <T extends string | number>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
}) => (
  <div
    role="group"
    aria-label={label}
    className="inline-flex shrink-0 rounded-md border border-mid-gray/30 p-0.5 text-xs"
  >
    {options.map((option) => (
      <button
        key={option.value}
        type="button"
        aria-pressed={value === option.value}
        // The one already chosen is not a change.
        onClick={() => option.value !== value && onChange(option.value)}
        className={`rounded px-2 py-0.5 cursor-pointer whitespace-nowrap transition-colors focus-visible:outline focus-visible:outline-logo-primary ${
          value === option.value
            ? "bg-logo-primary/30 font-medium"
            : "text-text/60 hover:text-text"
        }`}
      >
        {option.label}
      </button>
    ))}
  </div>
);
