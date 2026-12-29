<script>
  import { createProfileError, slugifyProfileId } from '../lib/profiles.js';

  let { onCreate, onCancel = () => {} } = $props();

  let name = $state('');
  let id = $state('');
  let home = $state('');
  let idTouched = $state(false);
  let busy = $state(false);
  let error = $state(/** @type {{ field: string, title: string, body: string, detail?: string | null, code: string | null } | null} */ (null));

  /** @param {string} field @param {string} title @param {string} body */
  function clientError(field, title, body) {
    return { field, title, body, detail: null, code: null };
  }

  /** @param {Event} event */
  function onNameInput(event) {
    name = /** @type {HTMLInputElement} */ (event.currentTarget).value;
    if (!idTouched) id = slugifyProfileId(name);
    if (error) error = null;
  }

  /** @param {Event} event */
  function onIdInput(event) {
    idTouched = true;
    id = /** @type {HTMLInputElement} */ (event.currentTarget).value;
    if (error) error = null;
  }

  /** @param {Event} event */
  function onHomeInput(event) {
    home = /** @type {HTMLInputElement} */ (event.currentTarget).value;
    if (error) error = null;
  }

  /** @param {SubmitEvent} event */
  async function handleSubmit(event) {
    event.preventDefault();
    if (busy) return;
    const trimmedName = name.trim();
    const trimmedId = (idTouched ? id : id || slugifyProfileId(name)).trim();
    const trimmedHome = home.trim();
    if (!trimmedName) {
      error = clientError('name', 'Escribe un nombre para el perfil', 'Se verá en la pantalla de perfiles de la consola.');
      return;
    }
    if (!trimmedId) {
      error = clientError(
        'id',
        'Escribe un identificador para el perfil',
        'Usa letras minúsculas, números, guiones o guiones bajos, empezando por letra o número.',
      );
      return;
    }
    if (!trimmedHome) {
      error = clientError(
        'home',
        'Escribe la carpeta del perfil',
        'Debe ser una carpeta que ya exista en el PC, con su ruta completa.',
      );
      return;
    }
    busy = true;
    error = null;
    try {
      const result = await onCreate({
        name: trimmedName,
        id: trimmedId,
        home: trimmedHome,
      });
      if (result && result.ok === false) {
        error = createProfileError(result.error);
      }
    } finally {
      busy = false;
    }
  }
</script>

<div class="panel create-panel">
  <h2>Nuevo perfil</h2>
  <p class="lede create-lede">
    Un perfil guarda las cuentas de Steam y las partidas de una persona o de un grupo. Cada perfil
    vive en su propia carpeta.
  </p>
  <form class="stack" onsubmit={handleSubmit} novalidate>
    <div class="field">
      <label for="profile-name">Nombre del perfil</label>
      <input
        class="input"
        id="profile-name"
        name="name"
        value={name}
        oninput={onNameInput}
        placeholder="Por ejemplo, Amigos"
        aria-describedby="profile-name-hint"
        aria-invalid={error?.field === 'name' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint" id="profile-name-hint">
        Se verá en la pantalla de perfiles de la consola.
      </div>
      {#if error?.field === 'name'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}
              <span class="error-detail">Detalle: {error.detail}</span>
            {/if}
            {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label for="profile-id">Identificador</label>
      <input
        class="input"
        id="profile-id"
        name="id"
        value={id}
        oninput={onIdInput}
        placeholder="Se crea a partir del nombre"
        aria-describedby="profile-id-hint"
        aria-invalid={error?.field === 'id' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint" id="profile-id-hint">
        Letras minúsculas, números, guiones o guiones bajos; máximo 32 caracteres. Si lo dejas
        vacío se crea a partir del nombre.
      </div>
      {#if error?.field === 'id'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}
              <span class="error-detail">Detalle: {error.detail}</span>
            {/if}
            {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label for="profile-home">Carpeta del perfil</label>
      <input
        class="input"
        id="profile-home"
        name="home"
        value={home}
        oninput={onHomeInput}
        placeholder="/home/tu-usuario/Perfiles/amigos"
        aria-describedby="profile-home-hint"
        aria-invalid={error?.field === 'home' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint" id="profile-home-hint">
        Tiene que ser una carpeta que ya exista en el PC. El servicio la registra tal cual: no la
        crea, no la mueve y no borra su contenido. Todavía no crea una carpeta nueva ni propone una
        ruta predeterminada.
      </div>
      {#if error?.field === 'home'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}
              <span class="error-detail">Detalle: {error.detail}</span>
            {/if}
            {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
          </span>
        </div>
      {/if}
    </div>

    {#if error?.field === 'form'}
      <div class="field-error form-error" role="alert">
        <span aria-hidden="true">!</span>
        <span>
          <strong>{error.title}.</strong> {error.body}
          {#if error.detail}
            <span class="error-detail">Detalle: {error.detail}</span>
          {/if}
          {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
        </span>
      </div>
    {/if}

    <div class="btn-row">
      <button type="submit" class="btn primary" disabled={busy} aria-busy={busy ? 'true' : undefined}>
        {busy ? 'Creando perfil…' : 'Crear perfil'}
      </button>
      <button type="button" class="btn" disabled={busy} onclick={() => onCancel()}>Cancelar</button>
    </div>
  </form>
</div>
