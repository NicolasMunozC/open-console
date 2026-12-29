<script>
  import { onMount, untrack } from 'svelte';
  import { slugifyGameId } from '../lib/games.js';

  let {
    mode = 'confirm',
    initial = { id: '', name: '', dir: '', exe: '', proton: '', args: [], noConhost: false },
    launchOptions = null,
    launchReason = null,
    protonDefault = null,
    argsUnknown = false,
    staleMessage = null,
    busy = false,
    error = null,
    onSubmit = () => {},
    onCancel = () => {},
  } = $props();

  const seed = untrack(() => ({ mode, initial }));
  let id = $state(String(seed.initial?.id || ''));
  let name = $state(String(seed.initial?.name || ''));
  let dir = $state(String(seed.initial?.dir || ''));
  let exe = $state(String(seed.initial?.exe || ''));
  let proton = $state(String(seed.initial?.proton || ''));
  let protonTouched = $state(false);
  let argSeq = 0;
  let argsTouched = $state(false);
  let argRows = $state(
    (Array.isArray(seed.initial?.args) ? seed.initial.args : []).map((value) => ({
      key: ++argSeq,
      value: String(value),
    })),
  );
  let noConhost = $state(seed.initial?.noConhost === true);
  let noConhostTouched = $state(false);
  let idTouched = $state(seed.mode !== 'add');
  let formEl = $state(/** @type {HTMLFormElement | null} */ (null));

  onMount(() => {
    const first = formEl?.querySelector('input:not([disabled]), textarea:not([disabled]), select:not([disabled])');
    if (first instanceof HTMLElement) first.focus();
  });

  /** @param {number} key @param {string} value */
  function updateArg(key, value) {
    argsTouched = true;
    argRows = argRows.map((row) => (row.key === key ? { ...row, value } : row));
  }

  function addArg() {
    argsTouched = true;
    argSeq += 1;
    argRows = [...argRows, { key: argSeq, value: '' }];
  }

  /** @param {number} key */
  function removeArg(key) {
    argsTouched = true;
    argRows = argRows.filter((row) => row.key !== key);
  }

  const prefix = `${seed.mode}-${seed.initial?.id || 'new'}`;
  const title =
    seed.mode === 'confirm'
      ? 'Confirmar juego detectado'
      : seed.mode === 'edit'
        ? 'Editar datos del juego'
        : 'Añadir juego a mano';
  const lede =
    seed.mode === 'confirm'
      ? 'Revisa los datos detectados. Al confirmarlos, el juego queda pendiente hasta que lo pruebes una vez en una consola; hasta entonces las consolas no lo ven.'
      : seed.mode === 'edit'
        ? 'Cambia los datos del juego. Si cambias algún dato, al guardar el juego volverá a quedar pendiente y las consolas dejarán de verlo hasta que lo pruebes otra vez. Si no cambias nada en un juego listo, seguirá listo.'
        : 'Al añadirlo a mano, el juego queda listo al momento para las consolas; no hace falta prueba.';
  const submitLabel =
    seed.mode === 'confirm'
      ? 'Confirmar juego'
      : seed.mode === 'edit'
        ? 'Guardar y volver a probar'
        : 'Añadir juego';

  /** @param {Event & { currentTarget: HTMLInputElement }} event */
  function onNameInput(event) {
    name = event.currentTarget.value;
    if (seed.mode === 'add' && !idTouched) id = slugifyGameId(name);
  }

  /** @param {SubmitEvent} event */
  function handleSubmit(event) {
    event.preventDefault();
    if (busy || staleMessage) return;
    onSubmit({
      id,
      name,
      dir,
      exe,
      proton,
      protonTouched,
      args: argRows.map((row) => row.value),
      argsTouched,
      noConhost,
      noConhostTouched,
    });
  }
</script>

<div class="game-form-wrap" data-game-form={seed.mode}>
  <h3 class="game-form-title">{title}</h3>
  <p class="lede game-form-lede">{lede}</p>
  {#if launchOptions !== null}
    <div class="card-soft game-launch-options" data-launch-options>
      <div class="small muted game-launch-title">
        Opciones de lanzamiento del acceso directo
      </div>
      <code class="cmd game-launch-text">{launchOptions || '(sin opciones)'}</code>
      <div class="detail-line">
        El servicio no pudo convertirlas en argumentos (texto de ocd, en inglés): {launchReason || 'El servicio no explicó el motivo.'}
      </div>
    </div>
  {/if}
  {#if argsUnknown}
    <div class="notice warn card-notice" role="status">
      <div>
        El servicio no devuelve los argumentos actuales de este juego. Si tenía argumentos, se
        conservarán los que ya tenga; escríbelos aquí solo si quieres cambiarlos.
      </div>
    </div>
  {/if}
  {#if staleMessage}
    <div class="notice err card-notice" role="alert" data-form-stale>
      <div>{staleMessage}</div>
    </div>
  {/if}
  <form class="stack" onsubmit={handleSubmit} novalidate bind:this={formEl}>
    <div class="field">
      <label for={`${prefix}-name`}>Nombre del juego</label>
      <input
        class="input"
        id={`${prefix}-name`}
        name="name"
        value={name}
        oninput={onNameInput}
        aria-invalid={error?.field === 'name' ? 'true' : undefined}
        disabled={busy}
      />
      {#if error?.field === 'name'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}<span class="error-code">Detalle: {error.detail}</span>{/if}
            <span class="error-code">Código: {error.code}</span>
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label for={`${prefix}-id`}>Identificador</label>
      <input
        class="input"
        id={`${prefix}-id`}
        name="id"
        value={id}
        oninput={(event) => {
          idTouched = true;
          id = event.currentTarget.value;
        }}
        placeholder="Se crea a partir del nombre"
        aria-invalid={error?.field === 'id' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint">
        Letras minúsculas, números, guiones o guiones bajos; máximo 32 caracteres.
      </div>
      {#if error?.field === 'id'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}<span class="error-code">Detalle: {error.detail}</span>{/if}
            <span class="error-code">Código: {error.code}</span>
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label for={`${prefix}-dir`}>Carpeta del juego en el PC</label>
      <input
        class="input"
        id={`${prefix}-dir`}
        name="dir"
        value={dir}
        oninput={(event) => (dir = event.currentTarget.value)}
        placeholder="/home/tu-usuario/Juegos/Mi juego"
        aria-invalid={error?.field === 'dir' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint">
        Tiene que ser una carpeta del PC que no sea tu carpeta personal ni la biblioteca de Steam.
      </div>
      {#if error?.field === 'dir'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}<span class="error-code">Detalle: {error.detail}</span>{/if}
            <span class="error-code">Código: {error.code}</span>
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label for={`${prefix}-exe`}>Ejecutable dentro de la carpeta</label>
      <input
        class="input"
        id={`${prefix}-exe`}
        name="exe"
        value={exe}
        oninput={(event) => (exe = event.currentTarget.value)}
        placeholder="Mi Juego.exe"
        aria-invalid={error?.field === 'exe' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint">El nombre del archivo dentro de la carpeta, por ejemplo Mi Juego.exe.</div>
      {#if error?.field === 'exe'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}<span class="error-code">Detalle: {error.detail}</span>{/if}
            <span class="error-code">Código: {error.code}</span>
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label for={`${prefix}-proton`}>Proton</label>
      <input
        class="input"
        id={`${prefix}-proton`}
        name="proton"
        value={proton}
        oninput={(event) => {
          proton = event.currentTarget.value;
          protonTouched = true;
        }}
        placeholder="El que use el PC por defecto"
        aria-invalid={error?.field === 'proton' ? 'true' : undefined}
        disabled={busy}
      />
      {#if protonDefault !== null && protonDefault !== undefined}
        <div class="hint" data-proton-default>
          {protonDefault ? `Por defecto del PC: ${protonDefault}` : 'Por defecto del PC'}
        </div>
      {/if}
      <div class="hint">
        Nombre de la carpeta del Proton instalado (por ejemplo GE-Proton11-14). Déjalo vacío para
        usar el Proton por defecto del PC.
      </div>
      {#if error?.field === 'proton'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}<span class="error-code">Detalle: {error.detail}</span>{/if}
            <span class="error-code">Código: {error.code}</span>
          </span>
        </div>
      {/if}
    </div>

    <div class="field" data-args-field>
      <div class="field-label">Argumentos</div>
      {#if argRows.length === 0}
        <div class="hint">Sin argumentos.</div>
      {/if}
      {#each argRows as row, index (row.key)}
        <div class="arg-row" data-arg-row>
          <label for={`${prefix}-arg-${row.key}`}>Argumento {index + 1}</label>
          <textarea
            class="input game-args"
            id={`${prefix}-arg-${row.key}`}
            name="args"
            rows="1"
            value={row.value}
            oninput={(event) => updateArg(row.key, event.currentTarget.value)}
            placeholder="(argumento vacío)"
            aria-invalid={error?.field === 'args' ? 'true' : undefined}
            disabled={busy}
          ></textarea>
          <button
            type="button"
            class="btn small"
            aria-label={`Quitar argumento ${index + 1}`}
            onclick={() => removeArg(row.key)}
            disabled={busy}
          >
            Quitar
          </button>
        </div>
      {/each}
      <div class="btn-row">
        <button type="button" class="btn small" onclick={addArg} disabled={busy}>
          Añadir argumento
        </button>
      </div>
      <div class="hint">
        Cada fila es un argumento completo: una fila vacía es un argumento vacío y los espacios o
        saltos de línea dentro de una fila se conservan tal cual.
      </div>
      {#if error?.field === 'args'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}<span class="error-code">Detalle: {error.detail}</span>{/if}
            <span class="error-code">Código: {error.code}</span>
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label class="check-row" for={`${prefix}-no-conhost`}>
        <input
          type="checkbox"
          id={`${prefix}-no-conhost`}
          name="no_conhost"
          checked={noConhost}
          onchange={(event) => {
            noConhost = event.currentTarget.checked;
            noConhostTouched = true;
          }}
          disabled={busy}
        />
        <span>Desactivar conhost (conhost.exe=d)</span>
      </label>
      <div class="hint">
        Solo para programas de consola que se cuelgan con el conhost de Wine; los juegos con ventana
        lo dejan desactivado.
      </div>
    </div>

    {#if error?.field === 'form'}
      <div class="field-error form-error" role="alert">
        <span aria-hidden="true">!</span>
        <span>
          <strong>{error.title}.</strong> {error.body}
          {#if error.detail}<span class="error-code">Detalle: {error.detail}</span>{/if}
          <span class="error-code">Código: {error.code}</span>
        </span>
      </div>
    {/if}

    <div class="btn-row">
      <button
        type="submit"
        class="btn primary"
        disabled={busy || Boolean(staleMessage)}
        aria-busy={busy ? 'true' : undefined}
      >
        {busy ? 'Guardando…' : submitLabel}
      </button>
      <button type="button" class="btn" disabled={busy} onclick={() => onCancel()}>Cancelar</button>
    </div>
  </form>
</div>
