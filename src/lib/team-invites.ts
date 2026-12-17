import { invoke } from "@tauri-apps/api/core";

/** The roles an invitation can grant. Owners are made by bootstrap, not invited. */
export type TeamInviteRole = "admin" | "member" | "launcher";

/** One pending (or accepted) invitation, as the local identity service returns it. */
export interface TeamInvite {
  id: string;
  email: string;
  role: string;
  groupIds: string[] | null;
  expiresAt: string;
  createdAt: string;
  createdBy: string;
  createdByEmail: string;
  acceptedAt?: string | null;
}

/** A freshly created invite: the token is shown once and never listed again. */
export interface CreatedTeamInvite {
  invite: TeamInvite;
  token: string;
}

/**
 * The roles `actorRole` may hand out. An admin can invite members and
 * launchers but not another admin; the service enforces the same rule.
 */
export function invitableRoles(
  actorRole: string | null | undefined,
): TeamInviteRole[] {
  if (actorRole === "owner") return ["admin", "member", "launcher"];
  if (actorRole === "admin") return ["member", "launcher"];
  return [];
}

export function listTeamInvites(): Promise<TeamInvite[]> {
  return invoke<{ invites?: TeamInvite[] } | TeamInvite[] | null>(
    "list_team_invites",
  ).then((reply) => {
    if (Array.isArray(reply)) return reply;
    return reply?.invites ?? [];
  });
}

export function createTeamInvite(
  email: string,
  role: TeamInviteRole | string | null,
  options: { groups?: string[] | null; expiresInDays?: number | null } = {},
): Promise<CreatedTeamInvite> {
  return invoke<CreatedTeamInvite>("create_team_invite", {
    email,
    role,
    groups: options.groups ?? null,
    expiresInDays: options.expiresInDays ?? null,
  });
}

export function cancelTeamInvite(inviteId: string): Promise<void> {
  return invoke<void>("cancel_team_invite", { inviteId });
}
