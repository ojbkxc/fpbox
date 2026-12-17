import * as React from "react";
import { useTranslation } from "react-i18next";
import { LoadingButton } from "@/components/loading-button";
import { CopyToClipboard } from "@/components/ui/copy-to-clipboard";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { translateBackendError } from "@/lib/backend-errors";
import {
  type CreatedTeamInvite,
  cancelTeamInvite,
  createTeamInvite,
  invitableRoles,
  listTeamInvites,
  type TeamInvite,
  type TeamInviteRole,
} from "@/lib/team-invites";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";

/** Pending invitations for a local team: create one, copy its token, cancel. */
export function TeamInvites({ actorRole }: { actorRole: string | undefined }) {
  const { t } = useTranslation();
  const roles = React.useMemo(() => invitableRoles(actorRole), [actorRole]);
  const canManage = roles.length > 0;
  const [invites, setInvites] = React.useState<TeamInvite[]>([]);
  const [isLoading, setIsLoading] = React.useState(true);
  const [error, setError] = React.useState<string | null>(null);
  const [email, setEmail] = React.useState("");
  const [role, setRole] = React.useState<TeamInviteRole>("member");
  const [isCreating, setIsCreating] = React.useState(false);
  const [created, setCreated] = React.useState<CreatedTeamInvite | null>(null);
  const [cancelling, setCancelling] = React.useState<string | null>(null);

  const load = React.useCallback(async () => {
    try {
      setInvites(await listTeamInvites());
      setError(null);
    } catch (err) {
      setError(translateBackendError(t, err));
    } finally {
      setIsLoading(false);
    }
  }, [t]);

  React.useEffect(() => {
    if (!canManage) {
      setIsLoading(false);
      return;
    }
    void load();
  }, [canManage, load]);

  // A role the signed-in actor may no longer hand out (a demotion from owner
  // to admin) falls back to the first one they may.
  React.useEffect(() => {
    if (roles.length > 0 && !roles.includes(role)) {
      setRole(roles[0]);
    }
  }, [roles, role]);

  const roleLabel = (value: string) =>
    value === "admin"
      ? t("sync.team.roleAdmin")
      : value === "launcher"
        ? t("sync.team.roleLauncher")
        : value === "owner"
          ? t("sync.team.roleOwner")
          : t("sync.team.roleMember");

  const formatWhen = (value: string) => {
    const date = new Date(value);
    return Number.isNaN(date.getTime()) ? value : date.toLocaleDateString();
  };

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    const trimmed = email.trim();
    if (!trimmed || isCreating) return;
    setIsCreating(true);
    try {
      const reply = await createTeamInvite(trimmed, role);
      setCreated(reply);
      setEmail("");
      showSuccessToast(t("teamInvites.created"));
      await load();
    } catch (err) {
      showErrorToast(translateBackendError(t, err));
    } finally {
      setIsCreating(false);
    }
  };

  const cancel = async (invite: TeamInvite) => {
    if (cancelling !== null) return;
    setCancelling(invite.id);
    try {
      await cancelTeamInvite(invite.id);
      setCreated((current) =>
        current?.invite.id === invite.id ? null : current,
      );
      showSuccessToast(t("teamInvites.cancelled"));
      await load();
    } catch (err) {
      showErrorToast(translateBackendError(t, err));
    } finally {
      setCancelling(null);
    }
  };

  return (
    <div className="flex flex-col gap-3" data-testid="team-invites">
      <div>
        <h3 className="text-sm font-medium">{t("teamInvites.title")}</h3>
        <p className="text-xs text-muted-foreground">
          {t("teamInvites.description")}
        </p>
      </div>

      {!canManage ? (
        <p
          data-testid="team-invite-forbidden"
          className="py-6 text-center text-xs text-muted-foreground"
        >
          {t("teamInvites.noPermission")}
        </p>
      ) : (
        <>
          <form
            className="flex flex-wrap items-end gap-2"
            onSubmit={(event) => void submit(event)}
          >
            <div className="min-w-48 flex-1 space-y-1.5">
              <Label
                htmlFor="team-invite-email"
                className="text-xs font-medium text-muted-foreground"
              >
                {t("teamInvites.email")}
              </Label>
              <Input
                id="team-invite-email"
                data-testid="team-invite-email"
                type="email"
                placeholder={t("teamInvites.emailPlaceholder")}
                value={email}
                onChange={(event) => setEmail(event.target.value)}
                autoComplete="off"
                spellCheck={false}
              />
            </div>
            <div className="space-y-1.5">
              <Label className="text-xs font-medium text-muted-foreground">
                {t("teamInvites.role")}
              </Label>
              <Select
                value={role}
                onValueChange={(value) => setRole(value as TeamInviteRole)}
              >
                <SelectTrigger
                  data-testid="team-invite-role"
                  variant="soft"
                  className="w-32"
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {roles.map((item) => (
                    <SelectItem key={item} value={item}>
                      {roleLabel(item)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <LoadingButton
              type="submit"
              size="sm"
              isLoading={isCreating}
              disabled={!email.trim()}
              data-testid="team-invite-create"
              className="h-9 rounded-lg text-xs"
            >
              {isCreating ? t("teamInvites.creating") : t("teamInvites.create")}
            </LoadingButton>
          </form>

          {created && (
            <div
              data-testid="team-invite-created"
              className="flex flex-col gap-2 rounded-lg bg-foreground/5 p-3"
            >
              <p className="text-xs font-medium">
                {t("teamInvites.tokenTitle")}
              </p>
              <p className="text-xs text-muted-foreground">
                {t("teamInvites.tokenHint")}
              </p>
              <div className="flex items-center gap-2">
                <code
                  data-testid="team-invite-token"
                  className="min-w-0 flex-1 overflow-x-auto rounded-md bg-foreground/10 px-2 py-1.5 text-xs select-all"
                >
                  {created.token}
                </code>
                <CopyToClipboard
                  text={created.token}
                  variant="soft"
                  size="sm"
                  aria-label={t("teamInvites.copy")}
                />
              </div>
              <p className="text-xs text-muted-foreground">
                {created.invite.email} · {roleLabel(created.invite.role)}
              </p>
            </div>
          )}

          {isLoading ? (
            <div className="space-y-2">
              <Skeleton className="h-10 w-full" />
              <Skeleton className="h-10 w-full" />
            </div>
          ) : error ? (
            <p
              data-testid="team-invite-error"
              className="py-6 text-center text-xs text-destructive-text"
            >
              {error}
            </p>
          ) : invites.length === 0 ? (
            <p
              data-testid="team-invite-empty"
              className="py-6 text-center text-xs text-muted-foreground"
            >
              {t("teamInvites.empty")}
            </p>
          ) : (
            <ul className="flex flex-col gap-0.5">
              {invites.map((invite) => {
                const accepted = Boolean(invite.acceptedAt);
                const expired =
                  !accepted &&
                  Date.parse(invite.expiresAt) <= Date.now() &&
                  !Number.isNaN(Date.parse(invite.expiresAt));
                return (
                  <li
                    key={invite.id}
                    data-invite={invite.id}
                    className="flex items-center justify-between gap-3 rounded-md px-2 py-1.5 text-sm hover:bg-foreground/5"
                  >
                    <span className="min-w-0 truncate">
                      <span className="font-medium">{invite.email}</span>{" "}
                      <span className="text-xs text-muted-foreground">
                        {roleLabel(invite.role)} ·{" "}
                        {accepted
                          ? t("teamInvites.accepted")
                          : expired
                            ? t("teamInvites.expired")
                            : t("teamInvites.expires", {
                                when: formatWhen(invite.expiresAt),
                              })}
                      </span>
                    </span>
                    {!accepted && (
                      <LoadingButton
                        variant="soft"
                        size="sm"
                        isLoading={cancelling === invite.id}
                        disabled={cancelling !== null}
                        onClick={() => void cancel(invite)}
                        data-testid="team-invite-cancel"
                        className="h-7 rounded-md text-xs"
                      >
                        {t("teamInvites.cancel")}
                      </LoadingButton>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}
    </div>
  );
}
