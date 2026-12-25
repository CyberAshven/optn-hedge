import { Component, type ReactNode } from 'react';
import { PROBLEMS } from './TestGuide';

/** Keeps the rest of the site usable when one page fails to draw. */
export class ErrorBoundary extends Component<{ children: ReactNode }, { error: Error | null }> {
  state: { error: Error | null } = { error: null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return (
      <div className="alert alert-error" role="alert">
        This page stopped working: {error.message} Your coins and contracts are not affected. Open another page or load
        this one again, and please{' '}
        <a href={PROBLEMS} target="_blank" rel="noreferrer">
          tell us what you did
        </a>
        .
      </div>
    );
  }
}
