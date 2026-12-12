import { useTranslation } from "react-i18next";
import { cn } from "@/lib/utils";

/**
 * Marks a surface as served by this install's own relay rather than Donut
 * cloud. Non-interactive, like the community "Cloud" label: it names where the
 * answer came from, it does not sell anything.
 */
export function LocalBadge({
  className,
  label,
}: {
  className?: string;
  label?: string;
}) {
  const { t } = useTranslation();
  return (
    <span
      data-slot="local-badge"
      className={cn(
        "rounded bg-foreground/8 px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground",
        className,
      )}
    >
      {label ?? t("community.localBadge")}
    </span>
  );
}
