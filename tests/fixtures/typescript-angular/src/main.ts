import { AppComponent } from './app/app.component';

export function bootstrap(): AppComponent {
  return new AppComponent();
}

console.log(APP_VERSION, bootstrap().title);
