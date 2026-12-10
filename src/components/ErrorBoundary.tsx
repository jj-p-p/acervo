import { Component, type ErrorInfo, type ReactNode } from "react";

interface State {
  error: Error | null;
}

interface Props {
  children: ReactNode;
  /** Inside a view: the error takes up only that view and the rest of the app keeps going (ADR-0024). */
  inline?: boolean;
}

/** If a view fails to render, the error is shown along with how to continue. */
export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("Error de interfaz", error, info.componentStack);
  }

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className={this.props.inline ? "page" : "welcome"}>
        <div className="welcome-card">
          <h1>Algo se rompió en la interfaz</h1>
          <p className="muted">
            Tus archivos no se tocaron: este error es solo de la pantalla. Puedes volver a intentarlo; si se
            repite, copia el detalle y repórtalo.
          </p>
          <pre className="card mono selectable" style={{ whiteSpace: "pre-wrap", maxHeight: 240, overflow: "auto" }}>
            {String(this.state.error.stack ?? this.state.error.message)}
          </pre>
          <div className="row">
            <button className="btn btn-primary" onClick={() => this.setState({ error: null })}>
              Reintentar
            </button>
            <button className="btn" onClick={() => window.location.reload()}>
              Recargar la aplicación
            </button>
          </div>
        </div>
      </div>
    );
  }
}
