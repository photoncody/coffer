// Questions for the user ("Uninstall this game?"), shown in the page by
// QuestionDialog. In the desktop client, the app's own questions ("Close
// Steam?", save conflicts) come here too, so a game controller can answer
// them: a native Windows dialog can't be worked with one.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface Question {
  id: number;
  title: string;
  message: string;
  kind: 'info' | 'warning';
  /** The choices, in order. The last one is the way out (Escape, B). */
  buttons: string[];
}

interface OpenQuestion extends Question {
  reply: (choice: number) => void;
}

/** Questions waiting for an answer; the first one is shown. */
export const questions = $state({ open: [] as OpenQuestion[] });

// The client numbers its questions from 0; the page's own go down from -1.
let nextId = -1;

/** Shows a question and resolves with the index of the chosen button. */
export function choose(message: string, buttons: string[], title = 'Coffer', kind: Question['kind'] = 'warning') {
  return new Promise<number>((reply) => {
    questions.open.push({ id: nextId--, title, message, kind, buttons, reply });
  });
}

export function answer(id: number, choice: number) {
  const question = questions.open.find((q) => q.id === id);
  if (!question) return;
  questions.open = questions.open.filter((q) => q.id !== id);
  question.reply(choice);
}

/** Answers the question on screen with its way out. */
export function cancelQuestion() {
  const question = questions.open[0];
  if (question) answer(question.id, question.buttons.length - 1);
}

let following = false;

/** Desktop client: shows the app's own questions in the page from now on. */
export async function followClientQuestions() {
  if (following) return;
  following = true;
  const add = (q: Question) => {
    if (questions.open.some((o) => o.id === q.id)) return;
    questions.open.push({ ...q, reply: (choice) => void invoke('answer_question', { id: q.id, choice }).catch(() => {}) });
  };
  await listen<Question>('question', (e) => add(e.payload));
  // Also tells the app that questions can come here; before this it uses
  // native dialogs. Returns those already waiting, e.g. after a reload.
  for (const q of await invoke<Question[]>('open_questions')) add(q);
}
