import { AppComponent } from './app.component';

export function checkTitle(): boolean {
  return new AppComponent().title === 'app';
}
