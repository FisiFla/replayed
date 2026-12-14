import type { MontageAspect, SequenceCut } from './types';

export const maxCuts = 64;
export const maxMs = 30 * 60 * 1000;
const key = 'replayed.sequenceProjects.v1';
const storedKeys = ['name', 'masterVolume', 'aspect', 'cuts', 'id', 'createdAtMs', 'start_ms', 'end_ms', 'volume', 'fill'];

// The creation timestamp belongs to the library row. Media start times can
// repeat across sessions, and a removed row's numeric id can be reused.
export interface ProjectCut extends Omit<SequenceCut, 'created_at_ms' | 'gain_bps'> {
  createdAtMs: number;
  volume?: number;
  fill?: boolean;
}

export interface SequenceProject {
  name: string;
  masterVolume?: number;
  aspect?: MontageAspect;
  cuts: ProjectCut[];
}

export function validProjectName(name: string): boolean {
  return !!name && name.trim() === name && name.length <= 64 && !/\p{Control}/u.test(name);
}

// Existing projects predate volume controls. Only an absent value means 100%.
function validVolume(value: number | undefined): boolean {
  return value === undefined || (Number.isInteger(value) && value >= 0 && value <= 100);
}

function validProject(project: SequenceProject): boolean {
  return typeof project?.name === 'string' && validProjectName(project.name)
    && validVolume(project.masterVolume)
    && (project.aspect === undefined || project.aspect === 'landscape'
      || project.aspect === 'square' || project.aspect === 'portrait')
    && Array.isArray(project.cuts) && project.cuts.length > 0 && project.cuts.length <= maxCuts
    && project.cuts.every((cut) => Number.isSafeInteger(cut?.id) && cut.id > 0
      && validVolume(cut.volume)
      && (cut.fill === undefined || typeof cut.fill === 'boolean')
      && Number.isSafeInteger(cut.createdAtMs) && cut.createdAtMs >= 0
      && Number.isSafeInteger(cut.start_ms) && cut.start_ms >= 0
      && Number.isSafeInteger(cut.end_ms) && cut.end_ms > cut.start_ms)
    && project.cuts.reduce((ms, cut) => ms + (cut.end_ms - cut.start_ms), 0) <= maxMs;
}

/** Storage errors must never turn an unreadable project list into an empty one on save. */
export function readProjects(): SequenceProject[] {
  const raw = localStorage.getItem(key);
  if (raw === null) return [];
  const projects: SequenceProject[] = JSON.parse(raw);
  if (!Array.isArray(projects) || !projects.every(validProject)
      || new Set(projects.map((p) => p.name.toLowerCase())).size !== projects.length) {
    throw new Error('Invalid project list.');
  }
  return projects;
}

export function hasProjects(): boolean {
  try {
    return readProjects().length > 0;
  } catch {
    // Keep the Projects entry point available to display the storage error.
    return true;
  }
}

/** Only update the exact version the editor opened. Another window may have saved meanwhile. */
export function writeProjects(previous: SequenceProject | null, next: SequenceProject | null) {
  const projects = readProjects();
  if (previous) {
    const index = projects.findIndex((p) => p.name === previous.name);
    if (JSON.stringify(projects[index], storedKeys) !== JSON.stringify(previous, storedKeys)) {
      throw new Error('The saved project changed. Reopen it or save under a new name.');
    }
    projects.splice(index, 1);
  }
  if (next) {
    if (!validProject(next)) throw new Error('Check the project name and cut ranges.');
    if (projects.some((p) => p.name.toLowerCase() === next.name.toLowerCase())) {
      throw new Error('That name is taken. Open the saved project or choose another name.');
    }
    projects.unshift(next);
  }
  // Keep only the name, source identities and edit decisions.
  localStorage.setItem(key, JSON.stringify(projects, storedKeys));
  return projects;
}

/** Keep volume boundaries for the renderer. It can copy touching cuts with a
 * single seek while still applying different levels within that piece. */
export function assemblyCuts(cuts: SequenceCut[]): SequenceCut[] {
  const result: SequenceCut[] = [];
  for (const { id, created_at_ms, start_ms, end_ms, gain_bps } of cuts) {
    const previous = result.at(-1);
    if (previous?.id === id && previous.created_at_ms === created_at_ms
        && previous.end_ms === start_ms && previous.gain_bps === gain_bps) {
      previous.end_ms = end_ms;
    } else result.push({ id, created_at_ms, start_ms, end_ms, gain_bps });
  }
  return result;
}
