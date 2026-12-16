<script lang="ts">
  // Shows the first waiting question as a modal dialog. The way out (the
  // last button) has the focus to begin with, so a second press of A on a
  // controller, or of Enter, doesn't uninstall a game by accident.
  import { tick } from 'svelte';
  import { answer, cancelQuestion, questions } from '../lib/questions.svelte';

  let dialog = $state<HTMLDialogElement>();
  const current = $derived(questions.open[0]);

  $effect(() => {
    if (!dialog) return;
    if (current) {
      void current.id;
      if (!dialog.open) dialog.showModal();
      tick().then(() => dialog?.querySelector<HTMLElement>('[data-way-out]')?.focus());
    } else if (dialog.open) {
      dialog.close();
    }
  });

  function onCancel(event: Event) {
    event.preventDefault();
    cancelQuestion();
  }

  // The browser may close the dialog itself (Escape pressed twice): show it
  // again while questions are waiting.
  function onClose() {
    if (questions.open.length && dialog && !dialog.open) dialog.showModal();
  }
</script>

<dialog bind:this={dialog} oncancel={onCancel} onclose={onClose} aria-labelledby="question-title">
  {#if current}
    <h2 id="question-title">{current.title}</h2>
    <p class="message">{current.message}</p>
    <div class="row buttons">
      {#each current.buttons as label, i (i)}
        <button
          class="btn"
          class:primary={i === 0 && current.buttons.length > 1}
          type="button"
          data-way-out={i === current.buttons.length - 1 ? '' : undefined}
          onclick={() => answer(current.id, i)}
        >
          {label}
        </button>
      {/each}
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: min(520px, calc(100vw - 48px));
    padding: 24px;
    color: var(--text);
    background: var(--bg-raised);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: var(--shadow);
  }

  dialog::backdrop {
    background: rgb(0 0 0 / 60%);
  }

  .message {
    white-space: pre-line;
    margin: 0 0 20px;
  }

  .buttons {
    justify-content: flex-end;
  }
</style>
