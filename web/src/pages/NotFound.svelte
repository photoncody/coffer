<script lang="ts">
  import { href } from '../lib/router.svelte';
</script>

<div class="empty">
  <h1>Page not found</h1>
  <p><a href={href('/')}>Back to the library</a></p>
</div>
