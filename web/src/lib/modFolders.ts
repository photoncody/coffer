import type { ModSettings } from './types';

// Where games usually keep their mods, offered to the admin as a start.
const known: [title: RegExp, folder: string, ownFolder: boolean, nexusDomain: string][] = [
  [/^x4 foundations/, 'extensions', true, 'x4foundations'],
  [/^the elder scrolls v skyrim (special|anniversary) edition|^skyrim (special|anniversary) edition/, 'Data', false, 'skyrimspecialedition'],
  [/^(the elder scrolls v )?skyrim$/, 'Data', false, 'skyrim'],
  [/^(the elder scrolls iv )?oblivion( game of the year edition)?( deluxe)?$/, 'Data', false, 'oblivion'],
  [/^(the elder scrolls iii )?morrowind/, 'Data Files', false, 'morrowind'],
  [/^fallout new vegas/, 'Data', false, 'newvegas'],
  [/^fallout 3/, 'Data', false, 'fallout3'],
  [/^fallout 4/, 'Data', false, 'fallout4'],
  [/^starfield/, 'Data', false, 'starfield'],
  [/^stardew valley/, 'Mods', true, 'stardewvalley'],
  [/^rimworld/, 'Mods', true, 'rimworld'],
  [/^7 days to die/, 'Mods', true, '7daystodie'],
  [/^mount (and )?blade (ii|2) bannerlord/, 'Modules', true, 'mountandblade2bannerlord'],
  [/^valheim/, 'BepInEx/plugins', true, 'valheim'],
];

export function suggestedModSettings(title: string): ModSettings | null {
  const plain = title
    .toLowerCase()
    .replace(/['’™®]/g, '')
    .replace(/[^a-z0-9]+/g, ' ')
    .trim();
  const hit = known.find(([pattern]) => pattern.test(plain));
  return hit ? { folder: hit[1], own_folder: hit[2], nexus_domain: hit[3] } : null;
}
