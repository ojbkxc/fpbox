import { useTranslation } from "react-i18next";
import { useCloudAuth } from "@/hooks/use-cloud-auth";
import { cn } from "@/lib/utils";

/**
 * The line shown where a feature needs Donut's own cloud on a community-mode
 * install. Renders nothing when community mode is off, or when an account is
 * signed in — then the server has answered, and the ordinary plan prompts are
 * the truthful ones. See docs/entitlement-gates.md for what stays cloud-only.
 */
export function CommunityNotice({ className }: { className?: string }) {
  const { t } = useTranslation();
  const { communityMode, user } = useCloudAuth();
  if (!communityMode || user) return null;
  return (
    <p
      data-slot="community-notice"
      className={cn(
        "max-w-md text-xs leading-relaxed text-muted-foreground",
        className,
      )}
    >
      {t("community.officialCloudOnly")}
    </p>
  );
}
