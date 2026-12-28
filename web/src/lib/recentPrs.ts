import { api } from '../api';
import { phoneMode } from './phone';
import { savedValue, saveValue } from './recoveryStorage';

const slot = 'recent-prs';
const limit = 10;
const encoder = new TextEncoder();

interface RecentPr {
  url: string;
  repo: string;
  number: number;
  title: string;
}

// Derive the repo and number from the destination, including on GitHub Enterprise.
/** The address the server gives this pull request, whatever follows it here. */
export function prUrl(url: string): string | undefined {
  const pr = pullRequest(url);
  return pr && `https://${new URL(url).host}/${pr.repo}/pull/${pr.number}`;
}

export function pullRequest(url: unknown, title?: unknown): RecentPr | undefined {
  if (typeof url !== 'string' || !/^https:\/\/[^/\s\\]/i.test(url) || encoder.encode(url).length > 2048) return;
  let parsed: URL;
  try { parsed = new URL(url); } catch { return; }
  if (!parsed.hostname || parsed.username || parsed.password) return;
  const match = /^\/([^/]+\/[^/]+)\/pull\/([1-9]\d*)(?:\/|$)/.exec(parsed.pathname);
  if (!match) return;
  const number = Number(match[2]);
  if (!Number.isSafeInteger(number)) return;
  return { url, repo: match[1], number, title: typeof title === 'string' ? title.trim().slice(0, 120) : '' };
}

/** A link to a comment or the checks of a PR is still that PR. */
function samePr(a: RecentPr, b: RecentPr) {
  return a.number === b.number && a.repo.toLowerCase() === b.repo.toLowerCase() && new URL(a.url).host === new URL(b.url).host;
}

export function recentPrs(): RecentPr[] {
  if (phoneMode()) return [];
  const saved = savedValue<unknown>(slot);
  const prs: RecentPr[] = [];
  if (!Array.isArray(saved)) return [];
  for (const entry of saved) {
    const pr = pullRequest(entry?.url, entry?.title);
    if (pr && !prs.some(p => samePr(p, pr))) prs.push(pr);
    if (prs.length === limit) break;
  }
  return prs;
}

/** Chat links can also open a PR, without knowing its title. */
export async function openWebLink(url: string, title?: string) {
  if (phoneMode()) return;
  const { ok } = await api.openUrl(url);
  const pr = ok && pullRequest(url, title);
  if (!pr) return;
  const prior = recentPrs();
  pr.title ||= prior.find(p => samePr(p, pr))?.title ?? '';
  const next = [pr, ...prior.filter(p => !samePr(p, pr))].slice(0, limit);
  saveValue(slot, next.map(({ url, title }) => ({ url, title })));
}
