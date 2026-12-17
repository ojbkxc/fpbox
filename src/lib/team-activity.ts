import { invoke } from "@tauri-apps/api/core";

/** One line of the team's log, as the cloud returns it. */
export interface TeamActivityItem {
  id: number;
  at: string;
  actor: { userId: string | null; email: string | null; kind: string };
  action: string;
  target: { type: string | null; id: string | null; name: string | null };
  detail: Record<string, unknown> | null;
  source: "server" | "client";
}

export interface TeamActivityPage {
  items: TeamActivityItem[];
  nextCursor: string | null;
}

/** The actions this build has words for, by the key under `teamActivity.actions`. */
const ACTION_KEYS: Record<string, string> = {
  "member.invite": "memberInvite",
  "member.join": "memberJoin",
  "member.login": "memberLogin",
  "member.remove": "memberRemove",
  "member.role_change": "memberRoleChange",
  "member.access_change": "memberAccessChange",
  "invitation.cancel": "invitationCancel",
  "profile.launch": "profileLaunch",
  "profile.stop": "profileStop",
  "profile.create": "profileCreate",
  "profile.rename": "profileRename",
  "profile.update": "profileUpdate",
  "profile.edit": "profileUpdate",
  "profile.bulk_update": "profileBulkUpdate",
  "profile.delete": "profileDelete",
  "profile.restore": "profileRestore",
  "profile.sync_on": "profileSyncOn",
  "profile.sync_off": "profileSyncOff",
  "proxy.create": "proxyCreate",
  "proxy.update": "proxyUpdate",
  "proxy.delete": "proxyDelete",
  "group.create": "groupCreate",
  "group.update": "groupUpdate",
  "group.delete": "groupDelete",
  "vpn.create": "vpnCreate",
  "vpn.update": "vpnUpdate",
  "vpn.delete": "vpnDelete",
  "extension.add": "extensionAdd",
  "extension.update": "extensionUpdate",
  "extension.delete": "extensionDelete",
  "extension.group_create": "extensionGroupCreate",
  "extension.group_update": "extensionGroupUpdate",
  "extension.group_delete": "extensionGroupDelete",
  "template.create": "templateCreate",
  "template.update": "templateUpdate",
  "template.delete": "templateDelete",
  "status.create": "statusCreate",
  "status.update": "statusUpdate",
  "status.delete": "statusDelete",
};

/** The fields a desktop names in `detail.fields`, by their key under `teamActivity.fields`. */
const FIELD_KEYS: Record<string, string> = {
  name: "name",
  group: "group",
  tags: "tags",
  note: "note",
  clear_on_close: "clearOnClose",
  window_color: "windowColor",
  launch_hook: "launchHook",
  proxy_bypass_rules: "proxyBypassRules",
  dns_blocklist: "dnsBlocklist",
  dns_server: "dnsServer",
  start_urls: "startUrls",
  status: "status",
  fingerprint: "fingerprint",
  proxy: "proxy",
  vpn: "vpn",
  extension_group: "extensionGroup",
  bookmarks: "bookmarks",
  extensions: "extensions",
};

const ACTOR_KINDS = new Set([
  "desktop",
  "web",
  "mcp",
  "service",
  "remote_vm",
  "system",
]);

/** The translation key for `action`, or null for one this build does not know. */
export function actionKey(action: string): string | null {
  return ACTION_KEYS[action] ?? null;
}

/** The translation keys of the fields an edit names, in order, known ones only. */
export function fieldKeys(detail: TeamActivityItem["detail"]): string[] {
  const fields = detail?.fields;
  if (!Array.isArray(fields)) return [];
  return fields.flatMap((field) =>
    typeof field === "string" && FIELD_KEYS[field] ? [FIELD_KEYS[field]] : [],
  );
}

/** The actor kind to name, or null when the line needs none. */
export function actorKind(kind: string): string | null {
  return ACTOR_KINDS.has(kind) ? kind : null;
}

/**
 * The `teamActivity.via.*` key for a line, or null when it needs no "via"
 * note. A server-recorded event names the service as its actor; that is the
 * team service itself, not an API-key caller, so "with an API key" would be
 * wrong and the note is left off.
 */
export function actorVia(
  item: Pick<TeamActivityItem, "actor" | "source">,
): string | null {
  const kind = actorKind(item.actor.kind);
  if (!kind || kind === "system") return null;
  if (kind === "service" && item.source !== "client") return null;
  return kind;
}

export interface MemberChangeSummary {
  kind: "role" | "groups";
  /** For a role change: the old and new role names. */
  from?: string;
  to?: string;
  /** For an access change: "all" groups or how many. */
  groups?: "all" | number;
}

/**
 * What a member event's detail says, accepting the cloud shape (`from`/`to`
 * and `groups`) and the earlier role/previousRole and groupIds spellings.
 */
export function memberChangeSummary(
  action: string,
  detail: TeamActivityItem["detail"],
): MemberChangeSummary | null {
  if (!detail) return null;
  if (action === "member.role_change") {
    const from =
      typeof detail.from === "string"
        ? detail.from
        : typeof detail.previousRole === "string"
          ? detail.previousRole
          : null;
    const to =
      typeof detail.to === "string"
        ? detail.to
        : typeof detail.role === "string"
          ? detail.role
          : null;
    return from && to ? { kind: "role", from, to } : null;
  }
  if (action === "member.access_change") {
    if (detail.groups === "all") return { kind: "groups", groups: "all" };
    if (typeof detail.groups === "number") {
      return { kind: "groups", groups: detail.groups };
    }
    if (detail.groupIds === null) return { kind: "groups", groups: "all" };
    if (Array.isArray(detail.groupIds)) {
      return { kind: "groups", groups: detail.groupIds.length };
    }
  }
  return null;
}

/**
 * What to call the target: the name this computer knows it by, else the name
 * in the log, else a short id. Null when the action has no target.
 */
export function targetLabel(
  target: TeamActivityItem["target"],
  localNames: ReadonlyMap<string, string>,
): string | null {
  if (!target.id) return target.name;
  return localNames.get(target.id) ?? target.name ?? shortId(target.id);
}

function shortId(id: string): string {
  return id.length > 8 ? `${id.slice(0, 8)}…` : id;
}

export const ACTIVITY_PAGE = 50;

/** Which part of the log to read. Empty fields read everything. */
export interface ActivityFilter {
  actorUserId?: string;
  targetType?: string;
  /** ISO 8601: the oldest entry to include. */
  since?: string;
}

/** The item types the log can be narrowed to, as the cloud names them. */
export const ACTIVITY_TARGET_TYPES = [
  "profile",
  "proxy",
  "group",
  "vpn",
  "extension",
  "template",
  "status",
  "member",
  "invitation",
] as const;

/** How far back the log reads, in days, or every entry. */
export const ACTIVITY_PERIODS = ["1", "7", "30", "all"] as const;
export type ActivityPeriod = (typeof ACTIVITY_PERIODS)[number];

/** The `since` for a period, counted back from `now`. */
export function sinceFor(
  period: ActivityPeriod,
  now: Date = new Date(),
): string | undefined {
  if (period === "all") return undefined;
  return new Date(now.getTime() - Number(period) * 86_400_000).toISOString();
}

export function listTeamActivity(
  cursor: string | null,
  filter: ActivityFilter = {},
): Promise<TeamActivityPage> {
  return invoke<TeamActivityPage>("list_team_activity", {
    cursor,
    limit: ACTIVITY_PAGE,
    filter,
  });
}

/** Saves the filtered log as CSV at `path`; resolves to the row count. */
export function exportTeamActivityCsv(
  path: string,
  filter: ActivityFilter = {},
): Promise<number> {
  return invoke<number>("export_team_activity_csv", { path, filter });
}

/** A team member, as the cloud lists them. */
export interface TeamMember {
  userId: string;
  email: string | null;
  role: string;
  /** The groups this member may reach, or null for every group. */
  groupAccess: string[] | null;
}

/** The access entry for profiles in no group. */
export const UNGROUPED_ACCESS = "__ungrouped__";

export function listTeamMembers(): Promise<TeamMember[]> {
  return invoke<TeamMember[] | null>("list_team_members").then(
    (members) => members ?? [],
  );
}

/** Limits a member to `groups`, or gives back every group with null. */
export function setTeamMemberAccess(
  userId: string,
  groups: string[] | null,
): Promise<TeamMember> {
  return invoke<TeamMember>("set_team_member_access", { userId, groups });
}

/** Whether `actor` may change the access of `member`. The cloud checks again. */
export function canChangeAccess(
  actorRole: string | undefined,
  member: TeamMember,
): boolean {
  if (member.role === "owner") return false;
  if (actorRole === "owner") return true;
  return actorRole === "admin" && member.role !== "admin";
}
